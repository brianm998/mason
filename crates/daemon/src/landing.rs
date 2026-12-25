// SPDX-License-Identifier: GPL-3.0-or-later

//! The landing engine's coordinator (Part 9). Tasks in the landing step join a
//! per-project queue; a coordinator thread forms batches from it by rank,
//! window and size; each batch merges its tasks into a disposable integration
//! branch in a persistent worktree, runs the suites once over the union diff,
//! walks the red ladder if they fail (rerun the failures, blame by impact,
//! bisect by halves, then ask), and promotes by fast-forward under the
//! repository lock. Only the tasks to blame are parked; the rest land.
//!
//! Nothing here is the only copy of anything: a task's landing job waits for
//! its verdict and a restarted daemon re-queues every task still in the
//! landing step. Assembling a batch resets the integration branch and merges
//! again, and a task already in the base is reported as landed, so a crash at
//! any phase resumes by doing the same steps over.

/// Words the batch's note carries for a run that was killed at its limit (s702): `mason report`
/// counts batches by them.
pub const TIMED_OUT_ONCE: &str = "timed out once";
/// The second kill of the same batch.
pub const TIMED_OUT_TWICE: &str = "timed out twice";

use crate::batch_red_tests::{self as red_tests, Run as TestRun};
use crate::daemon::{now_ms, Daemon};
use crate::definition_selection::{self, Impact};
use crate::jobs::Ctx;
use crate::landing_base_first;
use crate::landing_triage;
use crate::newtests::Added;
use crate::revert_blame::{self, Action, Candidate as Suspect, Facts};
use mason_adapters::ci_infra::{all_infra, all_never_got_a_runner};
use mason_adapter_api::service::{
    BuildSystemAdapter, CheckCounts, Checks, CiHeld, CiJobCounts, CiRunJobs, CiState, CiVerdict,
    GitHostAdapter, Observed, PollEvent, Poller, PrState, Review,
};
use mason_core::landing_step::{place, steps_view, PostLandEnd, StepId};
use mason_core::progress::{Change, Figure};
use mason_core::*;
use mason_landing::audit::{self, Removal};
use mason_landing::batch::{Assembled, Batch, BatchTask, Finish};
use mason_landing::config::{self, LandingConfig, Rung};
use mason_landing::git;
use mason_landing::plan::{self, Candidate, Footprint, Formation};
use mason_testing::Selection;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// How a task's landing ended, as its landing job sees it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// In the base (or was already).
    Landed,
    /// In the base with a verified fix-forward commit.
    FixedForward(String),
    /// Back to development, with the reason and what to tell the agent.
    SentBack { reason: String, feedback: String },
    /// Back to development because the change conflicts with the base or with the
    /// rest of its batch: the change is not wrong, the base moved. Not a red round.
    Conflict { reason: String, feedback: String },
    /// Could not land and retrying will not help.
    Failed(String),
    /// The base is red (or the environment differs): nobody is blamed and the task waits behind
    /// the freeze. Never retried by itself (#2921).
    BaseRed(String),
    /// A suite changed the checkout under the batch: the owner looks. Never retried by itself.
    Tampered(String),
    /// The host refused our credentials: nothing is wrong with the change. Landing is held for
    /// the project; the task stays in landing and submits again when the hold lifts.
    Held,
    /// The environment (git, GitHub, a node, an unreadable base file) kept a step from giving
    /// a result: nothing is the task's fault. The task stays in landing, shows why, and joins
    /// the queue again after a pause; no failure and no strike is charged (decision 3127).
    Waiting(String),
}

/// The store's step rows as the pure module reads them.
pub(crate) fn step_entries(
    rows: &[mason_store::BatchStepRow],
) -> Vec<mason_core::landing_step::Entry> {
    rows.iter()
        .filter_map(|r| {
            Some(mason_core::landing_step::Entry {
                step: StepId::from_id(&r.step)?,
                round: r.round,
                entered_ms: r.entered_at,
                left_ms: r.left_at,
                outcome: r.outcome.clone(),
            })
        })
        .collect()
}

/// What a batch's runner knows of its steps between store reads.
#[derive(Default)]
struct StepTrack {
    /// The step the batch is in, with the round it was entered in.
    current: Option<(StepId, u64)>,
}

/// How long the own tests of a batch's minimum may take by measured times (decision 3472).
const OWN_TESTS_BUDGET_MS: u64 = 10 * 60 * 1000;
/// What a test nothing has timed yet counts: the bound a regression test is kept under.
const UNTIMED_TEST_MS: u64 = 10_000;

/// Marks the runner's waits as the minimum's until dropped, then restores the earlier mark.
struct KeptGuard<'a>(&'a Mutex<crate::remote::Kept>, crate::remote::Kept);

impl<'a> KeptGuard<'a> {
    fn new(cell: &'a Mutex<crate::remote::Kept>, kept: crate::remote::Kept) -> Self {
        let mut g = cell.lock().unwrap_or_else(|e| e.into_inner());
        let before = std::mem::replace(&mut *g, kept);
        KeptGuard(cell, before)
    }
}

impl Drop for KeptGuard<'_> {
    fn drop(&mut self) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = self.1;
    }
}

/// A member whose own test failed in the minimum.
struct OwnRed {
    task: u64,
    suite: String,
    names: Vec<String>,
    log: String,
}

/// One own test or exit script of a member, with what it is expected to cost.
struct OwnItem {
    task: u64,
    suite: String,
    /// The test's fn name, or the script's path.
    name: String,
    exit: bool,
    ms: u64,
}

/// Quickest first, while the total stays within `budget_ms`: what runs, and what waits.
fn fit_own(mut items: Vec<OwnItem>, budget_ms: u64) -> (Vec<OwnItem>, Vec<OwnItem>) {
    items.sort_by(|a, b| (a.ms, a.task, &a.name).cmp(&(b.ms, b.task, &b.name)));
    let mut used = 0u64;
    let n = items
        .iter()
        .take_while(|i| {
            used = used.saturating_add(i.ms);
            used <= budget_ms
        })
        .count();
    let wait = items.split_off(n);
    (items, wait)
}

/// Whether every task of a batch is immune to testing (`flags`, one per task, true when the task
/// has a `tests:all` debt). An empty batch is not.
fn batch_all_immune(flags: &[bool]) -> bool {
    !flags.is_empty() && flags.iter().all(|f| *f)
}

/// Does a red run's summary say it was cancelled (a run cut off is no verdict)?
fn cancelled_summary(summary: &str) -> bool {
    let s = summary.to_ascii_lowercase();
    s.contains("cancel") || s.contains("cut off")
}

/// Remember a member the batch held back (replacing an earlier entry for it).
fn note_held_back(
    rows: &mut Vec<mason_store::HeldBackRow>,
    task: u64,
    kind: &str,
    files: &str,
    mates: &[u64],
) {
    rows.retain(|r| r.task != task);
    rows.push(mason_store::HeldBackRow {
        task,
        kind: kind.into(),
        files: files.into(),
        mates: mates
            .iter()
            .map(|m| format!("#{m}"))
            .collect::<Vec<_>>()
            .join(", "),
    });
}

/// The batch note's line for the members it held back (#2616), or none.
fn held_back_note(rows: &[mason_store::HeldBackRow]) -> Option<String> {
    let line = |kind: &str| {
        rows.iter()
            .filter(|r| r.kind == kind)
            .map(|r| {
                let with = if r.mates.is_empty() {
                    String::new()
                } else {
                    format!("conflicts with {} in ", r.mates)
                };
                format!("#{} ({with}{})", r.task, r.files.trim().replace('\n', ", "))
            })
            .collect::<Vec<_>>()
            .join(", ")
    };
    let (d, e) = (line("deferred"), line("ejected"));
    let mut parts = vec![];
    if !d.is_empty() {
        parts.push(format!("deferred to the next batch: {d}"));
    }
    if !e.is_empty() {
        parts.push(format!("sent back for a conflict: {e}"));
    }
    (!parts.is_empty()).then(|| parts.join("; "))
}

/// The progress line of a task deferred out of a batch that ended without it.
pub(crate) fn deferred_message(batch: u64, why: &str, place: Option<usize>) -> String {
    let place = place.map_or(String::new(), |k| {
        format!(", place {k} in the landing queue")
    });
    format!("deferred from batch #{batch} ({why}): waiting for the next batch{place}")
}

/// Did the run of any of these tasks end because the task was canceled, failed or retried (its
/// open run is another one or none, and the run's outcome says why)? A run that ended as a
/// verdict of this batch (landed, sent back) is not a departure.
fn run_departed(d: &Daemon, pairs: &[(TaskId, StepRunId)]) -> bool {
    let Ok(world) = d.world() else {
        return false;
    };
    pairs.iter().any(|(t, run)| {
        world.open_run(*t) != Some(*run)
            && world.step_runs.get(run).is_some_and(|r| {
                matches!(
                    r.outcome,
                    Some(StepOutcome::Canceled | StepOutcome::Superseded | StepOutcome::Failed)
                )
            })
    })
}

#[derive(Clone, Debug)]
struct Wait {
    task: TaskId,
    /// The landing step run this task waits in (its progress record).
    run: StepRunId,
    branch: String,
    /// The branch's head when the task joined the queue: the commit the batch merges.
    head: String,
    rank: u64,
    ready_at: u64,
    footprint: Footprint,
}

#[derive(Clone, Debug)]
struct Running {
    slot: usize,
    footprint: Footprint,
    link: Arc<Link>,
    /// Every member fixes a red on the base: no other batch starts while it runs.
    red: bool,
}

/// Where a running batch stands, for the batch stacked on it.
#[derive(Clone, Debug, Default)]
enum Tip {
    /// No tree of it is being verified.
    #[default]
    Assembling,
    /// The merge commit being verified.
    Verifying(String),
    /// The batch ended: the commit it moved the base to, if it landed one.
    Done(Option<String>),
}

/// What a running batch tells the batches stacked on it, and which one it is stacked on
/// (task 1385). Held by the batch's [`Running`] entry and by whatever is stacked on it, so
/// it outlives the batch.
#[derive(Debug, Default)]
struct Link {
    /// The batch's row, for messages.
    batch: std::sync::atomic::AtomicU64,
    tip: Mutex<Tip>,
    /// It went red once: nothing stacks on it again, whatever its reruns find.
    failed: std::sync::atomic::AtomicBool,
    /// The batch this one is (or was last) stacked on.
    ahead: Mutex<Option<Arc<Link>>>,
    /// The owner abandoned the batch (`POST /batches/{id}/abandon`), with this reason: its runs
    /// stop, nothing it found counts, and its members queue again without a mark against them.
    abandoned: Mutex<Option<String>>,
}

impl Link {
    fn tip(&self) -> Tip {
        self.tip.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn set_tip(&self, t: Tip) {
        *self.tip.lock().unwrap_or_else(|e| e.into_inner()) = t;
    }

    fn failed(&self) -> bool {
        self.failed.load(std::sync::atomic::Ordering::SeqCst)
    }

    fn ahead(&self) -> Option<Arc<Link>> {
        self.ahead.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn abandoned(&self) -> Option<String> {
        self.abandoned
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn set_ahead(&self, a: Option<Arc<Link>>) {
        *self.ahead.lock().unwrap_or_else(|e| e.into_inner()) = a;
    }

    /// The batch has ended; a landing already told stays told.
    fn end(&self) {
        let landed = {
            let mut t = self.tip.lock().unwrap_or_else(|e| e.into_inner());
            if !matches!(*t, Tip::Done(_)) {
                *t = Tip::Done(None);
            }
            matches!(*t, Tip::Done(Some(_)))
        };
        // What it was stacked on matters only while it can still be passed over.
        if landed {
            self.set_ahead(None);
        }
    }
}

/// A batch's tree built on the unlanded merge commit `sha` of the batch `ahead`.
struct Stack {
    ahead: Arc<Link>,
    sha: String,
    /// Latched: once the result stopped counting it never counts again.
    lost: std::sync::atomic::AtomicBool,
}

impl Stack {
    /// Why nothing run on this tree counts any more, if so: the batch ahead went red, was
    /// rebuilt, ended without landing, or landed another commit than the one built on.
    fn lost(&self) -> Option<String> {
        use std::sync::atomic::Ordering::SeqCst;
        let n = self.ahead.batch.load(SeqCst);
        let why = || {
            format!(
                "superseded: batch #{n} ahead of it did not land the tree this one was built on"
            )
        };
        if self.lost.load(SeqCst) {
            return Some(why());
        }
        let holds = match self.ahead.tip() {
            Tip::Done(Some(c)) => plan::usable_result(&self.sha, &c),
            Tip::Verifying(h) => !self.ahead.failed() && plan::usable_result(&self.sha, &h),
            Tip::Assembling | Tip::Done(None) => false,
        };
        if holds {
            return None;
        }
        self.lost.store(true, SeqCst);
        Some(why())
    }

    /// Has the base got the commit this tree was built on?
    fn landed(&self) -> bool {
        matches!(self.ahead.tip(), Tip::Done(Some(c)) if plan::usable_result(&self.sha, &c))
    }
}

/// A project's speculation state (task 1385). Kept in memory; a restart rebuilds the window by
/// replaying the stored batch outcomes (`Landing::seed_speculation`).
struct Speculation {
    window: plan::SpeculativeWindow,
    /// The latest batches, oldest first: `true` went red.
    recent: std::collections::VecDeque<bool>,
}

impl Speculation {
    fn new(max: usize) -> Self {
        Speculation {
            window: plan::SpeculativeWindow::new(max),
            recent: Default::default(),
        }
    }
}

#[derive(Default)]
struct State {
    waiting: HashMap<ProjectId, Vec<Wait>>,
    verdicts: HashMap<TaskId, Verdict>,
    running: HashMap<ProjectId, Vec<Running>>,
    /// Batches (by their link's address) that went red and are being searched (rerun, fix,
    /// blame, split): they no longer hold their lane, so the next batch may form beside them.
    searching: HashSet<usize>,
    coordinators: HashSet<ProjectId>,
    /// Tasks in a running batch that have not been given a verdict yet: what a batch that
    /// panics owes an answer to.
    owed: HashSet<TaskId>,
    /// The head each task joined the queue with, kept until its verdict (what a force binds to
    /// once the task is in a running batch and no longer in `waiting`).
    heads: HashMap<TaskId, String>,
    /// Batches in a row each task was deferred for a conflict with its mates (#2783).
    deferrals: HashMap<TaskId, u32>,
    /// Milliseconds tasks waited with nothing running, per project.
    idle_ms: HashMap<ProjectId, u64>,
    /// Bumped by every wake, so a wake between a look and a wait is not lost.
    gen: u64,
    /// Things the owner should know while they are true: `(project, key) -> (kind, text)`.
    attention: HashMap<(ProjectId, String), (String, String)>,
    /// Projects whose tasks failed by a refused landing configuration were looked at since the
    /// configuration was last refused (#2852).
    config_swept: HashSet<ProjectId>,
    /// What the pre-check predicts a waiting task breaks in the base tip (a semantic finding).
    /// It no longer sends the task back: the batch's build decides. Kept from the pass that
    /// found it until the task has a verdict.
    semantic_pending: HashMap<TaskId, Vec<String>>,
    /// The `landing` wait recorded for each queued task: its run and the text it shows.
    queue_waits: HashMap<TaskId, (StepRunId, String)>,
    /// The last landing configuration of each project that this daemon read and accepted: used
    /// while the base's file is refused (a key or value this build does not know).
    last_good_config: HashMap<ProjectId, LandingConfig>,
    /// Projects whose batches wait for the environment (git, GitHub, a node gave no result):
    /// when the next batch may start. Nobody is blamed meanwhile.
    env_hold: HashMap<ProjectId, Instant>,
    /// The base tip at which a freeze's failed fix task was last sent back to landing (#2918).
    fix_swept: HashMap<(ProjectId, u64), String>,
    /// Since when a project's landing configuration could not be read (git failed).
    unread_since: HashMap<ProjectId, Instant>,
    /// A self-update is waiting for the running batches to finish: no new batch starts and
    /// the queues keep what they hold. It only holds batches back; it never changes a verdict.
    draining: bool,
    /// While draining: how long a new check, suite or landing batch may be expected to run and
    /// still start ([`crate::drainfill::work_window`], #1601). `None`: none starts.
    drain_work: Option<Duration>,
    /// Projects whose batch was admitted during the drain because it is expected to end before
    /// the drain would; it runs to its end and the takeover waits for it.
    admitted: HashSet<ProjectId>,
    /// While draining: batches go on forming and running, because a takeover reopens a batch in
    /// its first verification instead of abandoning it ([`crate::reopen`]).
    survive: bool,
    /// While draining: checks and suites whose run a restart finds again (GitHub, node, step
    /// host) are not held at their door (#2090).
    work_survives: bool,
    /// Batches of a dead daemon that may be reopened, per project, until their tasks rejoin
    /// the queue (or cannot).
    offers: HashMap<ProjectId, Vec<crate::reopen::Offer>>,
    /// Offers whose batch is being started again, by sorted task ids.
    reopened: HashMap<Vec<u64>, crate::reopen::Offer>,
    /// Reopened batches whose first verification may reuse a green result of the same batch
    /// over the same tree.
    green_reuse: HashSet<u64>,
    /// Per project, the tasks the queue is collecting for: still moving toward landing while a
    /// batch waits out its window. Empty when nothing waits on anyone.
    collecting: HashMap<ProjectId, Vec<u64>>,
    /// Per project, when the owner closed the batch window (ms): the next formation treats the
    /// window as elapsed, once. Not kept across a restart: the window then opens afresh.
    close_window: HashMap<ProjectId, u64>,
    /// Per task, how many batches formed while it waited and was left out because of a conflict
    /// (#2824): at the limit it is taken first.
    passed_over: HashMap<u64, u32>,
    /// The (task, head) pairs whose "not landed alone" line was already logged (#3130).
    not_alone_said: HashSet<(u64, String)>,
    /// Queued tasks marked landed because their head was already on the base, per project, since
    /// the daemon started (#3176).
    in_base_marked: HashMap<ProjectId, u64>,
    /// When the base was last fetched for the in-base look, so a pass does not fetch every second.
    in_base_fetched: HashMap<ProjectId, Instant>,
    /// Per project, the (task, head) pairs the in-base look found not on the base tip it last
    /// saw, so a pass with the same tip does not ask git again.
    in_base_memo: HashMap<ProjectId, InBaseMemo>,
    /// Per project, what git said about each queued head against the base tip the land-alone
    /// check last saw, so a pass does not ask again for a pair it already knows.
    solo_git_memo: HashMap<ProjectId, SoloGitMemo>,
    /// Projects whose last batch stopped for want of the network (#1185): when to look next
    /// whether a fetch of the base works. No batch starts until one does.
    offline: HashMap<ProjectId, Instant>,
    /// Batches checked as the cause of a red base (decision 1401): `None` while the check runs
    /// and once it is settled; the time to look again after one that proved nothing.
    /// Keyed by whether it was a dry run, so that switching it off checks the batch again.
    revert_checks: HashMap<(ProjectId, u64, bool), Option<Instant>>,
    /// Projects with such a check running: one at a time.
    reverting: HashSet<ProjectId>,
    /// Suspect batches whose hold was already said.
    revert_holds: HashSet<(ProjectId, u64)>,
    /// The speculative window and recent outcomes of the projects that stack batches.
    speculation: HashMap<ProjectId, Speculation>,
    /// Post-land runs of `verify = "after"` landings (#1673): landings waiting for one, and
    /// whether one runs now. Landings that arrive while it runs are folded into the next.
    postland: HashMap<ProjectId, PostLandQueue>,
    /// Projects whose last post-land run was red: no new task is admitted until a green one.
    postland_holds: HashMap<ProjectId, PostLandHold>,
    /// Pairs of tasks whose merge needed a conflict resolved: they never share a batch while
    /// both wait (#2493). Dropped when a task leaves the queue.
    apart: HashMap<ProjectId, Vec<(u64, u64)>>,
    /// Tasks whose conflict a resolver resolved while assembling a batch (#3025): iffy.
    resolved: HashSet<u64>,
    /// Where each forming batch's assembly stands (task 2818): the words and when it last moved.
    forming: HashMap<u64, (String, u64)>,
    /// How each recent batch was chosen (#2826): its tasks (sorted), the plan note and the
    /// number of waiting tasks held out, as the conflict graph said when it formed.
    plans: Vec<(Vec<u64>, String, u32)>,
    /// Predicted conflicts of the waiting tasks, by trial merge in the background (#2822).
    predict: HashMap<ProjectId, crate::conflictpredict::Predict>,
    /// Each project's base tip as the outside-push watch last judged it (#3172).
    outside: HashMap<ProjectId, crate::outside_push::Watch>,
}

/// Landings waiting for a post-land run: `(batch, commit)` in landing order.
#[derive(Default)]
struct PostLandQueue {
    running: bool,
    pending: Vec<(u64, String)>,
}

/// Why a project admits nothing new, and the task filed for it.
#[derive(Clone, Debug)]
pub struct PostLandHold {
    pub reason: String,
    pub fix: Option<u64>,
}

/// The suites the post-land run of `range` runs (#3132): the tiers' suites that the impact of
/// the folded range's diff picks, plus the suites that open debts of tasks in the range owe,
/// minus the suites already proved whole on the tip's tree. The second value lists the debts the
/// run pays. A range whose diff cannot be read runs every suite, as before. The whole run is the
/// nightly's.
pub fn post_land_selection(
    d: &Daemon,
    p: &crate::config::ProjectCfg,
    pid: ProjectId,
    cfg: &LandingConfig,
    def: &mason_definition::Definition,
    range: &[(u64, String)],
) -> (Vec<String>, Vec<u64>) {
    let mut all: Vec<String> = vec![];
    for t in ["batch", "clients", "exit", "post-land"] {
        if let Some(t) = cfg.tier(t) {
            for n in &t.suites {
                if !all.contains(n) && def.testing.suite(n).is_some() {
                    all.push(n.clone());
                }
            }
        }
    }
    let tip = range.last().map(|(_, c)| c.clone()).unwrap_or_default();
    let first = range.first().map(|(_, c)| c.clone()).unwrap_or_default();
    let Ok(parent) = git::run(&p.path, &["rev-parse", &format!("{first}^1")]) else {
        return (all, vec![]);
    };
    let parent = parent.trim().to_string();
    let paths = definition_selection::paths_between(&p.path, &parent, &tip);
    let impact = if definition_selection::has_definition(paths.as_deref()) {
        let mut i = Impact::between(&p.path, paths.clone(), &parent, &tip, &d.caps_for(p));
        i.require_approval(|change| change.reasons.is_empty());
        i
    } else {
        Impact::paths(paths.clone())
    };
    let exit = cfg.exit_suites().unwrap_or_default();
    let tiered: Vec<String> = all.iter().filter(|s| !exit.contains(s)).cloned().collect();
    let mut picked = impact.names(&def.testing.impact, tiered);
    let exit_paths =
        paths.unwrap_or_else(|| vec![mason_definition::definition_change::PATH.to_owned()]);
    crate::suites::add_exit_tier(&mut picked, exit, &exit_paths, |n| {
        def.testing.suite(n).is_some()
    });
    picked.retain(|n| all.contains(n));
    // The open debts of tasks this range landed. Rows owing no suite are dropped before any git
    // call, and the rest are answered from one `rev-list` of the range and one `for-each-ref`,
    // so the number of git calls does not grow with the number of open debts.
    let mut rows: Vec<(u64, u64, String, Vec<String>)> = vec![];
    let cur = d.current_def(pid);
    let tier: Vec<String> = cfg.batch_suites().map(<[String]>::to_vec).unwrap_or_default();
    for row in d
        .store
        .debts(None, true)
        .unwrap_or_default()
        .into_iter()
        .filter(|r| r.project == p.id)
    {
        let mut names = crate::suites::debt_suite_names_in(&cur, &tier, &row.scope);
        for line in row.owed.lines() {
            if let Some(n) = line.strip_prefix("suite:") {
                names.push(n.to_string());
            }
        }
        names.retain(|n| def.testing.suite(n).is_some());
        if !names.is_empty() {
            rows.push((row.id, row.task, row.landed.clone(), names));
        }
    }
    let mut owed = vec![];
    if !rows.is_empty() {
        let in_set: HashSet<String> = git::run(&p.path, &["rev-list", &format!("{parent}..{tip}")])
            .map(|s| s.lines().map(|l| l.trim().to_string()).collect())
            .unwrap_or_default();
        // The tips of the task branches of rows whose `landed` is empty.
        let mut tips: HashMap<String, String> = HashMap::new();
        let mut args: Vec<String> = vec![
            "for-each-ref".into(),
            "--format=%(refname) %(objectname)".into(),
        ];
        let before = args.len();
        for (_, task, landed, _) in &rows {
            if landed.is_empty() {
                args.push(format!("refs/heads/{}", p.branch(*task)));
            }
        }
        if args.len() > before {
            let refs: Vec<&str> = args.iter().map(String::as_str).collect();
            for line in git::run(&p.path, &refs).unwrap_or_default().lines() {
                if let Some((r, o)) = line.split_once(' ') {
                    tips.insert(r.to_string(), o.trim().to_string());
                }
            }
        }
        let is_full = |c: &str| c.len() == 40 && c.bytes().all(|b| b.is_ascii_hexdigit());
        for (id, task, landed, names) in rows {
            let commit = if landed.is_empty() {
                tips.get(&format!("refs/heads/{}", p.branch(task)))
                    .cloned()
                    .unwrap_or_default()
            } else {
                landed
            };
            let hit = if commit.is_empty() {
                false
            } else if is_full(&commit) {
                in_set.contains(&commit.to_ascii_lowercase())
            } else {
                // A short or symbolic commit: ask git, as before.
                let anc = |a: &str, b: &str| {
                    git::run(&p.path, &["merge-base", "--is-ancestor", a, b]).is_ok()
                };
                anc(&commit, &tip) && !anc(&commit, &parent)
            };
            if !hit {
                continue;
            }
            owed.push(id);
            for n in names {
                if !picked.contains(&n) {
                    picked.push(n);
                }
            }
        }
    }
    // A suite already proved whole on the tip's tree has nothing left to say.
    if let Ok(tree) = git::run(&p.path, &["rev-parse", &format!("{tip}^{{tree}}")]) {
        let tree = tree.trim();
        picked.retain(|n| {
            crate::suites::proved_whole(&d.store, &p.id, def, std::slice::from_ref(n), tree)
                .is_none()
        });
    }
    (picked, owed)
}

/// The suites of a post-land run that are red on the base: those that name a test or script
/// that ran and failed, and those that did not compile, which names none. Scripts that never
/// started, and a red with no failing test named, are no result (#3552).
fn post_land_red(r: &crate::suites::OverRun) -> std::collections::BTreeSet<String> {
    r.failed
        .iter()
        .filter(|s| {
            r.failing.get(*s).is_some_and(|t| !t.is_empty())
                || (!r.unfinished_without_failure(s) && did_not_compile(&r.notes, s))
        })
        .cloned()
        .collect()
}

/// Do the run's notes for `suite` say its build failed?
fn did_not_compile(notes: &[String], suite: &str) -> bool {
    let head = format!("{suite}: ");
    notes.iter().filter(|n| n.starts_with(&head)).any(|n| {
        n.contains("could not compile") || n.contains(&format!("Building `{suite}` failed"))
    })
}

/// A green post-land run: the tests it passed are no longer red on the base.
fn lift_red_entries(d: &Daemon, r: &crate::suites::OverRun) {
    for (suite, passed) in &r.passed {
        let _ = d.store.ledger_lift(suite, passed);
    }
}

/// At startup (#3012): the holds a red post-land run left are put back at once, and the landings
/// whose post-land run never finished are run again (one thread per project, once the
/// definitions are read). A hold that was lifted or a run that finished left nothing behind.
pub fn resume_post_land(d: &Arc<Daemon>) {
    for (name, reason, fix) in d.store.postland_holds().unwrap_or_default() {
        if let Some(pid) = d.project_id_by_name(&name) {
            d.landing
                .lock()
                .postland_holds
                .insert(pid, PostLandHold { reason, fix });
        }
    }
    let pending = d.store.postland_pending().unwrap_or_default();
    close_stale_post_land(d, &pending);
    let mut by_project: BTreeMap<String, Vec<(u64, String)>> = BTreeMap::new();
    for (name, batch, commit) in pending {
        by_project.entry(name).or_default().push((batch, commit));
    }
    for (name, landings) in by_project {
        let Some(pid) = d.project_id_by_name(&name) else {
            continue;
        };
        let d2 = d.clone();
        let spawned = std::thread::Builder::new()
            .name("postland-resume".into())
            .spawn(move || {
                let free = || d2.landing.postland_abandon(pid);
                crate::bg::guarded(&d2, "resuming post-land runs", free, || {
                    resume_project(&d2, pid, landings)
                });
            });
        if let Ok(t) = spawned {
            d.shutdown.track(t);
        }
    }
}

/// At startup: a landed batch still in its `post_land` step with no run owed to it was cut by a
/// restart and nothing will run for it again (#3878).
fn close_stale_post_land(d: &Daemon, pending: &[(String, u64, String)]) {
    for id in d.store.batches_with_open_step().unwrap_or_default() {
        if pending.iter().any(|(_, b, _)| *b == id) {
            continue;
        }
        let steps = d.store.batch_steps(id).unwrap_or_default();
        let post = StepId::PostLand.id();
        let Some(step) = steps.iter().find(|s| s.left_at.is_none() && s.step == post) else {
            continue;
        };
        let Some(row) = d.store.batch(id).ok().flatten() else {
            continue;
        };
        if row.phase != "landed" {
            continue;
        }
        let end = PostLandEnd::NoResult("the daemon restarted during the run".into());
        record_post_land(
            d,
            &row.project,
            &[id],
            &row.head,
            "range",
            &end,
            step.entered_at,
        );
    }
}

/// Record how a post-land run ended (#3878): one stored row, a line on each of its batches, and
/// the end of their open `post_land` step.
fn record_post_land(
    d: &Daemon,
    project: &str,
    batches: &[u64],
    tip: &str,
    kind: &str,
    end: &PostLandEnd,
    at_ms: u64,
) {
    let ids: Vec<String> = batches.iter().map(u64::to_string).collect();
    let _ = d.store.add_postland_run(&mason_store::PostlandRun {
        project: project.to_string(),
        batches: ids.join(","),
        tip: tip.to_string(),
        kind: kind.to_string(),
        outcome: end.word().to_string(),
        detail: end.detail().to_string(),
        at_ms,
    });
    for b in batches {
        let _ = d.store.append_batch_note(*b, &end.note());
        close_post_land_step(d, *b, end);
    }
}

/// End batch `b`'s `post_land` step with `end`, if that is the step it is in.
fn close_post_land_step(d: &Daemon, b: u64, end: &PostLandEnd) {
    let post = StepId::PostLand.id();
    let open = d
        .store
        .batch_steps(b)
        .unwrap_or_default()
        .iter()
        .any(|s| s.left_at.is_none() && s.step == post);
    if open {
        let _ = d.store.end_batch_step(b, end.word(), now_ms());
    }
}

fn resume_project(d: &Arc<Daemon>, pid: ProjectId, landings: Vec<(u64, String)>) {
    let _caller = mason_adapter_api::github_budget::as_caller("landing");
    // The definitions and the landing configuration are read first; a read that fails is tried
    // again a while later.
    let mut cfg = None;
    for _ in 0..60 {
        if d.is_shutting_down() {
            return;
        }
        if d.ready_to_admit() {
            if let Ok(c) = read_config(d, pid) {
                cfg = Some(c);
                break;
            }
        }
        if d.wait_for_shutdown(Duration::from_millis(500)) {
            return;
        }
    }
    let Some(p) = d.project(pid) else {
        return;
    };
    // The landings stay owed a run; the next start tries again.
    let not_resumed = |why: &str| {
        let ids: Vec<u64> = landings.iter().map(|l| l.0).collect();
        let tip = landings.last().map_or("", |l| l.1.as_str());
        let end = PostLandEnd::NoResult(format!("not run again after a restart: {why}"));
        record_post_land(d, &p.id, &ids, tip, "range", &end, now_ms());
    };
    let Some(cfg) = cfg else {
        not_resumed("the landing configuration could not be read");
        return;
    };
    let (ci, host) = match (|| -> Result<_, String> {
        Ok((crate::services::ci(p)?, crate::services::host(p)?))
    })() {
        Ok(x) => x,
        Err(why) => {
            not_resumed(&why);
            return;
        }
    };
    let def = d.current_def(pid);
    let link = Arc::new(Link::default());
    let r = Runner::new(d.clone(), pid, 0, vec![], cfg, "postland".into(), link, ci, host);
    let log_dir = d
        .cfg
        .task_dir(0)
        .parent()
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf)
        .join("batches");
    let mut first = true;
    for (batch, commit) in &landings {
        let runs_here = d.landing.postland_enter(pid, *batch, commit);
        if first && !runs_here {
            // A run of this process is going: it folds these landings in.
            return;
        }
        first = false;
    }
    let log_dir = log_dir.join(format!("{}-postland", landings.last().map_or(0, |l| l.0)));
    r.post_land_loop(&def, &log_dir);
}

/// The post-land run of a push landing did not make (#3172): `range` is `[(0, oldest outside
/// commit), (0, tip)]`, picked and run as a post-land range is, at landing rank. A red run's tests
/// go into the known-red ledger with one fix task per error signature. `Err` says why the run gave
/// no result (no checkout, no network); the watch tries the tip again. Every call records how it
/// ended (#3878).
pub fn run_outside_post_land(
    d: &Arc<Daemon>,
    pid: ProjectId,
    range: &[(u64, String)],
) -> Result<crate::outside_push::Ran, String> {
    let _caller = mason_adapter_api::github_budget::as_caller("landing");
    let p = d.project(pid).ok_or("no such project")?;
    let tip = range.last().ok_or("an empty range")?.1.clone();
    let ran = (|| {
        let cfg = read_config(d, pid).map_err(|e| e.to_string())?;
        let (ci, host) = (crate::services::ci(p)?, crate::services::host(p)?);
        let def = d.current_def(pid);
        let link = Arc::new(Link::default());
        let r = Runner::new(d.clone(), pid, 0, vec![], cfg, "postland".into(), link, ci, host);
        let log_dir = d
            .cfg
            .task_dir(0)
            .parent()
            .map_or_else(|| PathBuf::from("."), Path::to_path_buf)
            .join("batches")
            .join(format!("outside-{}", tip.get(..10).unwrap_or(&tip)));
        r.post_land_outside(range, &def, &log_dir)
    })();
    let ran = ran.map_err(|why: String| {
        if d.is_shutting_down() {
            "the daemon restarted during the run".to_string()
        } else {
            why
        }
    });
    let end = match &ran {
        Ok(r) if r.unfinished => PostLandEnd::Unfinished(
            "the suites only ran out of time; the range is run again".into(),
        ),
        Ok(r) if r.green => PostLandEnd::Green(String::new()),
        Ok(r) if r.fixes.is_empty() => PostLandEnd::Red("no new fix task filed".into()),
        Ok(r) => PostLandEnd::Red(format!(
            "fix task(s) {}",
            r.fixes
                .iter()
                .map(|f| format!("#{f}"))
                .collect::<Vec<_>>()
                .join(", ")
        )),
        Err(why) => PostLandEnd::NoResult(why.clone()),
    };
    record_post_land(d, &p.id, &[], &tip, "outside", &end, now_ms());
    ran
}

/// The definition and suites chosen over a checkout; `None`: they could not be worked out.
pub(crate) type Picked = Option<(mason_definition::Definition, Vec<String>)>;

/// How the untested-landing check (#3567) chooses what to run.
pub(crate) type UntestedPick<'a> =
    dyn Fn(&Path, &LandingConfig, &mason_definition::Definition) -> Picked + 'a;

/// A run of the untested-landing check (#3567) on `commit`, ranked as the landing of `tasks`, so
/// it is ahead of debt repay work. `pick` chooses the definition and suites over the checkout.
/// Returns as [`Runner::run_checkout`] does.
#[allow(clippy::type_complexity)]
pub(crate) fn run_untested(
    d: &Arc<Daemon>,
    pid: ProjectId,
    tasks: &[TaskId],
    commit: &str,
    log_dir: &Path,
    label: &str,
    pick: &UntestedPick,
) -> Option<Option<crate::suites::OverRun>> {
    let cfg = read_config(d, pid).ok()?;
    let p = d.project(pid)?;
    let (ci, host) = (|| -> Result<_, String> {
        Ok((crate::services::ci(p)?, crate::services::host(p)?))
    })()
    .ok()?;
    let def = d.current_def(pid);
    let link = Arc::new(Link::default());
    let mut r = Runner::new(d.clone(), pid, 0, vec![], cfg.clone(), "postland".into(), link, ci, host);
    r.member_tasks = tasks.to_vec();
    r.run_checkout("untested", &def, commit, log_dir, label, &|wt| {
        pick(wt, &cfg, &def)
    })
}

/// The exit scripts the untested-landing check runs: the change's own, then the coverage map's
/// picks while the landing budget (20 min by the weights) allows.
pub(crate) fn untested_exit_list(
    wt: &Path,
    base: &str,
    paths: &[String],
    own: &[String],
) -> Vec<String> {
    Runner::fit_exit(wt, base, paths, own, &[], true, &mut vec![]).run
}

impl State {
    /// Count `elapsed` as idle while tasks wait with nothing running; any other look ends the
    /// idle spell, so the reading is how long the queue has idled now, not a lifetime total.
    fn note_idle(&mut self, pid: ProjectId, waiting: bool, running: bool, elapsed: Duration) {
        if waiting && !running {
            *self.idle_ms.entry(pid).or_default() += elapsed.as_millis() as u64;
        } else {
            self.idle_ms.remove(&pid);
        }
    }
}

/// The landing queues of every project.
#[derive(Default)]
pub struct Landing {
    /// Added to the clock a batch's cause hunt is timed on (tests only move it).
    cause_skew_ms: std::sync::atomic::AtomicU64,
    m: Mutex<State>,
    cv: Condvar,
    /// Each batch's live CI, for the landing view (records only).
    pub ci: crate::batch_ci::CiBook,
}

impl Landing {
    /// What the outside-push watch remembers of the project's base tip (#3172).
    pub(crate) fn outside_watch(&self, p: ProjectId) -> crate::outside_push::Watch {
        self.lock().outside.get(&p).cloned().unwrap_or_default()
    }

    pub(crate) fn set_outside_watch(&self, p: ProjectId, w: crate::outside_push::Watch) {
        self.lock().outside.insert(p, w);
    }

    /// Whether a suspect batch of the project is being checked or reverted now.
    pub fn reverting(&self, p: ProjectId) -> bool {
        self.lock().reverting.contains(&p)
    }

    /// True the first time a suspect batch is reported as held back from a revert.
    pub(crate) fn note_revert_hold(&self, p: ProjectId, batch: u64) -> bool {
        self.lock().revert_holds.insert((p, batch))
    }

    fn claim_revert_check(&self, p: ProjectId, batch: u64, dry_run: bool) -> bool {
        let mut g = self.lock();
        if g.reverting.contains(&p) {
            return false;
        }
        match g.revert_checks.get(&(p, batch, dry_run)) {
            Some(None) => false,
            Some(Some(again)) if Instant::now() < *again => false,
            _ => {
                g.revert_checks.insert((p, batch, dry_run), None);
                g.reverting.insert(p);
                true
            }
        }
    }

    fn end_revert_check(&self, p: ProjectId, batch: u64, dry_run: bool, retry: bool) {
        let mut g = self.lock();
        g.reverting.remove(&p);
        if retry {
            g.revert_checks
                .insert((p, batch, dry_run), Some(Instant::now() + REVERT_RETRY));
        }
    }

    /// Something changed (a task flagged, a freeze lifted): look at the queue again.
    /// The hold a red post-land run put on admitting new tasks, if the project has one.
    pub fn post_land_hold(&self, p: ProjectId) -> Option<PostLandHold> {
        self.lock().postland_holds.get(&p).cloned()
    }

    /// End the project's post-land hold; `true` if there was one.
    fn lift_post_land_hold(&self, p: ProjectId) -> bool {
        self.lock().postland_holds.remove(&p).is_some()
    }

    /// End the project's post-land hold in memory and in the store (the owner's lift and the
    /// base-red lift); `true` if there was one. Wakes the queue.
    pub fn lift_post_land_hold_stored(&self, d: &Daemon, p: ProjectId) -> bool {
        let was = self.lift_post_land_hold(p);
        if let Some(name) = d.project(p).map(|x| x.id.clone()) {
            let _ = d.store.clear_postland_hold(&name);
        }
        if was {
            self.wake();
            d.poke();
        }
        was
    }

    /// Put a landing in the project's post-land queue. `true`: nothing runs yet, the caller
    /// runs it (and whatever arrives meanwhile); `false`: a run in progress will pick it up.
    fn postland_enter(&self, p: ProjectId, batch: u64, commit: &str) -> bool {
        let mut g = self.lock();
        let q = g.postland.entry(p).or_default();
        q.pending.push((batch, commit.to_string()));
        !std::mem::replace(&mut q.running, true)
    }

    /// The runner of `p` died: the next landing starts a new one, which takes what waits.
    fn postland_abandon(&self, p: ProjectId) {
        self.lock().postland.entry(p).or_default().running = false;
    }

    /// The landings to run now, folded into one run; `None` (and the runner is done) when
    /// none are waiting.
    fn postland_take(&self, p: ProjectId) -> Option<Vec<(u64, String)>> {
        let mut g = self.lock();
        let q = g.postland.entry(p).or_default();
        if q.pending.is_empty() {
            q.running = false;
            return None;
        }
        Some(std::mem::take(&mut q.pending))
    }

    /// A task's place in its project's landing queue, counting from 1 (#2611).
    pub fn queue_place(&self, task: TaskId) -> Option<usize> {
        self.lock()
            .waiting
            .values()
            .find_map(|q| q.iter().position(|w| w.task == task))
            .map(|i| i + 1)
    }

    pub fn wake(&self) {
        self.lock().gen += 1;
        self.cv.notify_all();
    }

    pub fn raise(&self, p: ProjectId, key: &str, kind: &str, text: &str) {
        self.lock()
            .attention
            .insert((p, key.to_string()), (kind.to_string(), text.to_string()));
    }

    pub fn clear(&self, p: ProjectId, key: &str) {
        self.lock().attention.remove(&(p, key.to_string()));
    }

    /// Is an alert with this key standing for the project (#2659)?
    pub fn alert_raised(&self, p: ProjectId, key: &str) -> bool {
        self.lock().attention.contains_key(&(p, key.to_string()))
    }

    /// `(key, kind, text)` of what is true now, for the alerts.
    pub fn attention(&self) -> Vec<(String, String, String)> {
        self.lock()
            .attention
            .iter()
            .map(|((p, k), (kind, text))| {
                (format!("landing:{}:{k}", p.0), kind.clone(), text.clone())
            })
            .collect()
    }

    pub fn idle_ms(&self, p: ProjectId) -> u64 {
        self.lock().idle_ms.get(&p).copied().unwrap_or(0)
    }

    /// The tasks a waiting batch is held for (still moving toward landing), as of the last look.
    pub fn collecting(&self, p: ProjectId) -> Vec<u64> {
        self.lock().collecting.get(&p).cloned().unwrap_or_default()
    }

    /// Has the owner closed the window of the project's next group, and has it not formed yet?
    pub fn window_close_pending(&self, p: ProjectId) -> bool {
        self.lock().close_window.contains_key(&p)
    }

    pub fn queued(&self, p: ProjectId) -> Vec<TaskId> {
        self.lock()
            .waiting
            .get(&p)
            .map(|v| v.iter().map(|w| w.task).collect())
            .unwrap_or_default()
    }

    /// The plan note recorded when the batch of `tasks` formed (#2826).
    pub fn plan_of(&self, tasks: &[u64]) -> Option<(String, u32)> {
        let mut key = tasks.to_vec();
        key.sort_unstable();
        self.lock()
            .plans
            .iter()
            .find(|p| p.0 == key)
            .map(|p| (p.1.clone(), p.2))
    }

    /// Where a forming batch's assembly stands: the words and when it last moved (task 2818).
    pub fn forming_of(&self, batch: u64) -> Option<(String, u64)> {
        self.lock().forming.get(&batch).cloned()
    }

    /// Hold new batches back (`true`) or let them start again. Queued tasks keep their place.
    pub fn set_draining(&self, on: bool) {
        {
            let mut g = self.lock();
            g.draining = on;
            g.survive = false;
            g.work_survives = false;
            g.drain_work = None;
            g.admitted.clear();
        }
        self.wake();
    }

    /// While draining: let checks and suites that survive a restart start at their door.
    pub fn set_work_survives(&self, on: bool) {
        self.lock().work_survives = on;
    }

    /// While draining: let batches form and run on, as the takeover reopens them.
    pub fn set_batches_survive(&self, on: bool) {
        self.lock().survive = on;
        self.wake();
    }

    pub(crate) fn set_offers(&self, p: ProjectId, v: Vec<crate::reopen::Offer>) {
        self.lock().offers.insert(p, v);
    }

    pub(crate) fn offers(&self, p: ProjectId) -> Vec<crate::reopen::Offer> {
        self.lock().offers.get(&p).cloned().unwrap_or_default()
    }

    /// Tell the running batch `batch` of project `p` that the owner abandoned it. `false` when no
    /// running batch has that id (nothing was running it: the caller ends the row itself).
    pub(crate) fn abandon_running(&self, p: ProjectId, batch: u64, reason: &str) -> bool {
        let g = self.lock();
        let Some(r) = g.running.get(&p).and_then(|v| {
            v.iter()
                .find(|x| x.link.batch.load(std::sync::atomic::Ordering::SeqCst) == batch)
        }) else {
            return false;
        };
        *r.link.abandoned.lock().unwrap_or_else(|e| e.into_inner()) = Some(reason.to_string());
        true
    }

    /// Take back an abandon mark set by [`Landing::abandon_running`] (the batch turned out to be
    /// past the point where it can be stopped).
    pub(crate) fn unabandon_running(&self, p: ProjectId, batch: u64) {
        let g = self.lock();
        if let Some(r) = g.running.get(&p).and_then(|v| {
            v.iter()
                .find(|x| x.link.batch.load(std::sync::atomic::Ordering::SeqCst) == batch)
        }) {
            *r.link.abandoned.lock().unwrap_or_else(|e| e.into_inner()) = None;
        }
    }

    pub(crate) fn remove_offer(&self, p: ProjectId, batch: u64) {
        if let Some(v) = self.lock().offers.get_mut(&p) {
            v.retain(|o| o.batch != batch);
        }
    }

    pub(crate) fn set_reopened(&self, o: crate::reopen::Offer) {
        let mut k: Vec<u64> = o.tasks.iter().map(|t| t.0).collect();
        k.sort_unstable();
        self.lock().reopened.insert(k, o);
    }

    fn reopened_slot(&self, ids: &[u64]) -> Option<usize> {
        let mut k = ids.to_vec();
        k.sort_unstable();
        self.lock().reopened.get(&k).map(|o| o.slot)
    }

    fn take_reopened(&self, ids: &[u64]) -> Option<crate::reopen::Offer> {
        let mut k = ids.to_vec();
        k.sort_unstable();
        self.lock().reopened.remove(&k)
    }

    /// The window new checks, suites and batches must fit while the drain waits. Wakes landing
    /// when a window opens or closes, so a held batch looks again at once.
    pub fn set_drain_work_window(&self, w: Option<Duration>) {
        let changed = {
            let mut g = self.lock();
            let changed = g.drain_work.is_some() != w.is_some();
            g.drain_work = w;
            changed
        };
        if changed {
            self.wake();
        }
    }

    /// The window a new check, suite or batch must fit now (`None`: none starts).
    pub fn drain_work_window(&self) -> Option<Duration> {
        self.lock().drain_work
    }

    /// Does the drain hold a check or suite that has not begun and is `expected` to run this
    /// long? Not one that fits the work window; one of unknown length is always held.
    pub fn holds_work(&self, expected: Option<Duration>) -> bool {
        let g = self.lock();
        g.draining && !g.work_survives && !crate::drainfill::admits(g.drain_work, expected)
    }

    /// While draining: may a batch start in `p` now? Only with no batch running there and one
    /// of the `typical` length that fits the work window (the one checks and suites use too: a
    /// waited-for check with no expected end counts as the time left to the deadline, so a
    /// long overdue check does not shut every batch out). An admitted project's batch is no longer
    /// held back; one that no longer fits is held again.
    pub fn drain_admits(&self, p: ProjectId, typical: Option<Duration>) -> bool {
        let mut g = self.lock();
        if !g.draining {
            return true;
        }
        if g.survive {
            g.admitted.insert(p);
            return true;
        }
        if g.running.get(&p).is_some_and(|v| !v.is_empty()) {
            return false;
        }
        let ok = crate::drainfill::admits(g.drain_work, typical);
        if ok {
            g.admitted.insert(p);
        } else {
            g.admitted.remove(&p);
        }
        ok
    }

    /// Does the drain hold back the batch work of project `p` (new batches, and the runs of a
    /// batch between boundaries)? Not for a batch admitted by [`Landing::drain_admits`].
    pub fn holds_batch_work(&self, p: ProjectId) -> bool {
        let g = self.lock();
        g.draining && !g.survive && !g.admitted.contains(&p)
    }

    #[cfg(test)]
    pub(crate) fn test_set_running(&self, p: ProjectId, on: bool) {
        let mut g = self.lock();
        let r = g.running.entry(p).or_default();
        r.clear();
        if on {
            r.push(Running {
                slot: 0,
                footprint: Footprint::default(),
                link: Arc::new(Link::default()),
                red: false,
            });
        }
    }

    pub fn draining(&self) -> bool {
        self.lock().draining
    }

    /// While draining: batches go on forming and running (the takeover reopens them).
    pub fn batches_survive(&self) -> bool {
        let g = self.lock();
        g.draining && g.survive
    }

    /// The project's batches are held back for the network.
    pub fn offline(&self, p: ProjectId) -> bool {
        self.lock().offline.contains_key(&p)
    }

    /// Hold the project's batches back until, after `wait`, a fetch of the base works.
    fn hold_network(&self, p: ProjectId, wait: Duration) {
        self.lock().offline.insert(p, Instant::now() + wait);
    }

    /// Hold the project's batches back for `wait` because the environment gave no result, and
    /// say so while it holds.
    fn hold_environment(&self, p: ProjectId, wait: Duration, text: &str) {
        self.lock().env_hold.insert(p, Instant::now() + wait);
        self.raise(p, ENV_HOLD_KEY, "environment", text);
    }

    /// The projects with a batch running now.
    pub fn busy_projects(&self) -> Vec<ProjectId> {
        let mut v: Vec<ProjectId> = self
            .lock()
            .running
            .iter()
            .filter(|(_, r)| !r.is_empty())
            .map(|(p, _)| *p)
            .collect();
        v.sort();
        v
    }

    /// Wait on the condvar (a finishing batch wakes it) for at most `tick`, or not at all if
    /// no project has a batch running. `true`: nothing is running now.
    pub fn wait_idle_once(&self, tick: Duration) -> bool {
        let idle = |g: &State| g.running.values().all(Vec::is_empty);
        let g = self.lock();
        if idle(&g) {
            return true;
        }
        let g = self
            .cv
            .wait_timeout(g, tick)
            .unwrap_or_else(|e| e.into_inner())
            .0;
        idle(&g)
    }

    /// The head a task waits to land with, in the queue or in a running batch.
    pub fn head_of(&self, t: TaskId) -> Option<String> {
        let g = self.lock();
        g.waiting
            .values()
            .flatten()
            .find(|w| w.task == t)
            .map(|w| w.head.clone())
            .or_else(|| g.heads.get(&t).cloned())
    }

    /// Is this task a member of a batch that is running (and owes it a verdict)?
    pub fn in_batch(&self, t: TaskId) -> bool {
        self.lock().owed.contains(&t)
    }

    /// The integration slots of the project's running batches: their worktrees are in use.
    pub fn running_slots(&self, p: ProjectId) -> Vec<usize> {
        self.lock()
            .running
            .get(&p)
            .map_or_else(Vec::new, |r| r.iter().map(|x| x.slot).collect())
    }

    pub fn running_batches(&self, p: ProjectId) -> usize {
        self.lock().running.get(&p).map_or(0, Vec::len)
    }

    /// The running batches that went red and left the line (#3022): nothing waits behind them.
    pub(crate) fn red_batches(&self, p: ProjectId) -> Vec<u64> {
        let g = self.lock();
        g.running.get(&p).map_or_else(Vec::new, |r| {
            r.iter()
                .filter(|r| g.searching.contains(&(Arc::as_ptr(&r.link) as usize)))
                .map(|r| r.link.batch.load(std::sync::atomic::Ordering::SeqCst))
                .collect()
        })
    }

    fn cause_now_ms(&self, d: &Daemon) -> u64 {
        d.started.elapsed().as_millis() as u64
            + self
                .cause_skew_ms
                .load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Test seam: move the clock `on_red.cause_cap` is measured on forward by `by`.
    pub fn advance_cause_clock(&self, by: Duration) {
        self.cause_skew_ms.fetch_add(
            by.as_millis() as u64,
            std::sync::atomic::Ordering::SeqCst,
        );
    }

    /// The project's speculative window and its recent outcomes, with the cap `max`.
    fn speculation(&self, p: ProjectId, max: usize) -> (usize, Vec<bool>) {
        let mut g = self.lock();
        let s = g
            .speculation
            .entry(p)
            .or_insert_with(|| Speculation::new(max));
        s.window.set_max(max);
        (s.window.size(), s.recent.iter().copied().collect())
    }

    /// Start the project's window from the stored outcomes if it has none yet (after a restart),
    /// and say how big it is.
    pub fn seed_speculation(&self, p: ProjectId, max: usize, outcomes: &[bool]) -> usize {
        let mut g = self.lock();
        let s = g.speculation.entry(p).or_insert_with(|| Speculation {
            window: plan::SpeculativeWindow::replay(max, outcomes),
            recent: outcomes.iter().copied().collect(),
        });
        s.window.set_max(max);
        s.window.size()
    }

    /// A batch went red (`true`) or landed without ever going red.
    fn note_outcome(&self, p: ProjectId, max: usize, red: bool) {
        let mut g = self.lock();
        let s = g
            .speculation
            .entry(p)
            .or_insert_with(|| Speculation::new(max));
        s.window.set_max(max);
        if red {
            s.window.on_red();
        } else {
            s.window.on_merge();
        }
        s.recent.push_back(red);
        while s.recent.len() > plan::RECENT_BATCHES {
            s.recent.pop_front();
        }
    }

    /// The running batch the next one may be stacked on, if the window has room: the latest
    /// one verifying a tree that has not gone red and that nothing is stacked on yet.
    fn stackable(&self, p: ProjectId, max: usize, fp: &Footprint) -> Option<Arc<Link>> {
        let (window, _) = self.speculation(p, max);
        let g = self.lock();
        let running = g.running.get(&p)?;
        // Only batches that still hold their lane use a window slot: one in its red ladder
        // (`searching`) has left the line, as `holding_lane` already says (decision 3278).
        // A batch of the other lane that shares no file takes no slot and is not stacked on
        // (#3803): a red fix never waits for, or builds on, a client batch beside it.
        let related = |r: &&Running| r.footprint.lane == fp.lane || !r.footprint.files.is_disjoint(&fp.files);
        let holding = running
            .iter()
            .filter(related)
            .filter(|r| !g.searching.contains(&(Arc::as_ptr(&r.link) as usize)))
            .count();
        if holding >= window {
            return None;
        }
        running
            .iter()
            .rev()
            .filter(related)
            .map(|r| &r.link)
            .find(|l| {
                !l.failed()
                    && matches!(l.tip(), Tip::Verifying(_))
                    && !running
                        .iter()
                        .any(|r| r.link.ahead().is_some_and(|a| Arc::ptr_eq(&a, l)))
            })
            .cloned()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.m.lock().unwrap_or_else(|e| e.into_inner())
    }
}

fn rank_of(p: Priority, task: TaskId) -> u64 {
    let p = match p {
        Priority::Urgent => 0,
        Priority::High => 1,
        Priority::Normal => 2,
        Priority::Low => 3,
    };
    p * 1_000_000_000 + task.0
}

// ---- configuration ------------------------------------------------------------

/// Why the landing configuration gave no answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigError {
    /// The file is there and says something wrong: landing is refused.
    Refused(String),
    /// Git failed, so nobody knows what the file says. No decision may be made.
    Unread(String),
}

impl std::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ConfigError::Refused(s) => f.write_str(s),
            ConfigError::Unread(s) => write!(f, "could not read .mason/landing.toml: {s}"),
        }
    }
}

/// The text of `.mason/landing.toml` on the base. `Ok("")` only when the base has no such
/// file (the defaults); a failed git call is an error, never an empty file.
fn read_config_text(p: &crate::config::ProjectCfg) -> Result<String, String> {
    // A commit's content never changes, so the text at one base tip is kept by (repo, tip sha):
    // a recompute with the base where it was starts no git. The tip is read from the ref files;
    // when they cannot say (`None`), git is asked every time, as before. Only a successful read is
    // kept, so a failed git call is never remembered as an answer.
    let tip = crate::file_hold::read_ref(&p.path, &p.base_ref());
    let Some(tip) = tip else {
        return read_config_text_uncached(p);
    };
    let key = (p.path.clone(), tip, CONFIG_PATH.to_string());
    if let Some(t) = config_text_cache_get(&key) {
        return Ok(t);
    }
    let text = read_config_text_uncached(p)?;
    config_text_cache_put(key, text.clone());
    Ok(text)
}

/// The path of the landing configuration on the base.
const CONFIG_PATH: &str = ".mason/landing.toml";

/// Entries kept by [`read_config_text`]: every project at its current tip. It was 8, and with 9
/// projects the oldest-first eviction missed on every pass (task 3298).
const CONFIG_TEXT_KEPT: usize = 64;

type ConfigKey = (std::path::PathBuf, String, String);

static CONFIG_TEXTS: std::sync::Mutex<Vec<(ConfigKey, String)>> = std::sync::Mutex::new(Vec::new());

fn config_text_cache_get(key: &ConfigKey) -> Option<String> {
    CONFIG_TEXTS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .find(|(k, _)| k == key)
        .map(|(_, t)| t.clone())
}

fn config_text_cache_put(key: ConfigKey, text: String) {
    let mut g = CONFIG_TEXTS.lock().unwrap_or_else(|e| e.into_inner());
    // Newest last; the oldest goes first. One repo keeps only its newest tip.
    g.retain(|(k, _)| !(k.0 == key.0 && k.2 == key.2));
    if g.len() >= CONFIG_TEXT_KEPT {
        g.remove(0);
    }
    g.push((key, text));
}

fn read_config_text_uncached(p: &crate::config::ProjectCfg) -> Result<String, String> {
    let base = p.base_ref();
    let listed = git::run(&p.path, &["ls-tree", &base, "--", ".mason/landing.toml"])
        .map_err(|e| e.to_string())?;
    if listed.trim().is_empty() {
        return Ok(String::new());
    }
    git::run(&p.path, &["show", &format!("{base}:.mason/landing.toml")]).map_err(|e| e.to_string())
}

/// Say once per distinct text (log) and while it holds (alert) that `landing.toml` has keys this
/// daemon skipped. `mason landing` shows them too (`config.ignored`).
fn note_ignored_keys(d: &Daemon, pid: ProjectId, project: &str, ignored: &[String]) {
    static SEEN: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
    let key = "config-ignored-keys";
    if ignored.is_empty() {
        d.landing.clear(pid, key);
        return;
    }
    let text = format!("{project}: .mason/landing.toml: {}", ignored.join("; "));
    {
        let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
        if !seen.contains(&text) {
            tracing::warn!("{text}");
            seen.push(text.clone());
        }
    }
    d.landing.raise(pid, key, "environment", &text);
}

/// `.mason/landing.toml` on the base branch; absent means the defaults.
pub fn load_config(d: &Daemon, pid: ProjectId) -> Result<LandingConfig, String> {
    read_config(d, pid).map_err(|e| e.to_string())
}

/// [`load_config`], telling a refused configuration from one that could not be read.
pub fn read_config(d: &Daemon, pid: ProjectId) -> Result<LandingConfig, ConfigError> {
    let p = d
        .project(pid)
        .ok_or_else(|| ConfigError::Refused("no such project".into()))?;
    let text = read_config_text(p).map_err(ConfigError::Unread)?;
    // Lenient: the file comes from the base branch and may be newer than this daemon, so a key
    // it does not know is skipped and reported, not a reason to stop landing.
    let c = config::parse_lenient(&text).map_err(|e| {
        ConfigError::Refused(format!("{} (.mason/landing.toml): {}", p.id, e.join("; ")))
    })?;
    note_ignored_keys(d, pid, &p.id, &c.ignored);
    let problems = config::service_problems(
        &c,
        p.remote.is_some(),
        p.services.host.is_some(),
        p.services.ci.is_some(),
    );
    if !problems.is_empty() {
        return Err(ConfigError::Refused(format!(
            "{}: {}",
            p.id,
            problems.join("; ")
        )));
    }
    // A suite's `whole_later` is the definition's claim that landing runs it whole (#676).
    let claims: Vec<(String, String)> = d
        .current_def(pid)
        .testing
        .suites
        .iter()
        .filter_map(|s| Some((s.name.clone(), s.whole_later?.name().to_string())))
        .collect();
    let problems = config::whole_later_problems(&c, &claims, p.services.ci.is_some());
    if !problems.is_empty() {
        return Err(ConfigError::Refused(format!(
            "{}: {}",
            p.id,
            problems.join("; ")
        )));
    }
    // `narrow = true` is only safe with a scheduled full test to catch what narrowing misses (s804).
    let problems =
        config::narrow_problems(&c, crate::schedule::has_full_test_trigger(&p.schedules()));
    if !problems.is_empty() {
        return Err(ConfigError::Refused(format!(
            "{}: {}",
            p.id,
            problems.join("; ")
        )));
    }
    if let Some(b) = &c.base {
        if *b != p.base {
            return Err(ConfigError::Refused(format!(
                "{}: landing.toml says base `{b}` but the project's base is `{}`",
                p.id, p.base
            )));
        }
    }
    Ok(c)
}

// ---- the landing job's side ------------------------------------------------------

fn with_replacements(mut names: Vec<String>, impact: &Impact) -> Vec<String> {
    if let Some(change) = impact.change() {
        for name in change.replacements.keys() {
            if !names.contains(name) {
                names.push(name.clone());
            }
        }
    }
    names
}

/// The footprint of the exact commit admitted to landing.
pub fn task_footprint(
    d: &Daemon,
    project: &crate::config::ProjectCfg,
    task: TaskId,
    head: &str,
) -> Footprint {
    let (paths, mut impact) = Impact::task(d, project, head);
    impact.require_approval(|change| {
        change.reasons.is_empty() || definition_selection::approved_head(d, task.0, head)
    });
    let def = d
        .project_id_by_name(&project.id)
        .map(|pid| d.current_def(pid));
    let suites = def
        .as_ref()
        .map(|def| {
            let names = def.testing.suites.iter().map(|s| s.name.clone()).collect();
            impact.names(&def.testing.impact, with_replacements(names, &impact))
        })
        .unwrap_or_default();
    let files = paths.unwrap_or_default();
    // The landing lane of the commit (#2736), as `lane_of_paths` decides it.
    let lane = match &def {
        Some(def) => {
            let base =
                mason_landing::git::run(&project.path, &["merge-base", &project.base_ref(), head])
                    .ok()
                    .map(|b| b.trim().to_string());
            let wt = project.path.clone();
            lane_of_paths(&files, &def.testing.impact, &def_suites(def), |p| {
                crate::scope::only_new_own_files_since(&wt, base.as_deref(), &[p.to_string()])
            })
        }
        None => plan::Lane::Rust,
    };
    let sorted_lines = d
        .project_id_by_name(&project.id)
        .and_then(|pid| load_config(d, pid).ok())
        .map(|cfg| cfg.resolve.sorted_lines)
        .unwrap_or_default();
    let (lists, solo) = list_marks(&project.path, &project.base_ref(), head, &sorted_lines);
    let covered = covered_tests_of(&files);
    Footprint {
        files: files.into_iter().collect(),
        suites: suites.into_iter().collect(),
        tests: test_names(&project.path, &project.base_ref(), head),
        lane,
        lists,
        solo,
        covered,
    }
}

/// The tests the fresh coverage map says run any of `files`; `None` when there is no fresh map or
/// it does not know every file (a new file, a non-Rust one): the whole suite is then assumed hit.
fn covered_tests_of(files: &[String]) -> Option<BTreeSet<String>> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let map = crate::covmap::load_fresh(now)?;
    covered_tests_in(&map, files)
}

fn covered_tests_in(map: &crate::covmap::CoverageMap, files: &[String]) -> Option<BTreeSet<String>> {
    if files.is_empty() || !files.iter().all(|f| map.knows(f)) {
        return None;
    }
    let set: BTreeSet<String> = files.iter().cloned().collect();
    let mut out = BTreeSet::new();
    for bin in map.bins.keys() {
        for t in map.tests_in_files(bin, &set) {
            out.insert(crate::covmap::test_key(bin, t));
        }
    }
    Some(out)
}

/// The `[resolve] sorted_lines` files the change `base...head` touches, and whether it removes
/// most of one (it replaces the list with a generated root).
fn list_marks(
    repo: &std::path::Path,
    base: &str,
    head: &str,
    sorted_lines: &[String],
) -> (BTreeSet<String>, bool) {
    if sorted_lines.is_empty() {
        return (BTreeSet::new(), false);
    }
    let numstat = mason_landing::git::run(
        repo,
        &[
            "diff",
            "--numstat",
            "--no-renames",
            &format!("{base}...{head}"),
        ],
    )
    .unwrap_or_default();
    list_marks_in(&numstat, sorted_lines, &|f| {
        mason_landing::git::run(repo, &["show", &format!("{base}:{f}")])
            .map(|t| t.lines().count())
            .unwrap_or(0)
    })
}

/// [`list_marks`] from the text of `git diff --numstat` and the base's line count per file.
fn list_marks_in(
    numstat: &str,
    sorted_lines: &[String],
    base_lines: &dyn Fn(&str) -> usize,
) -> (BTreeSet<String>, bool) {
    let mut lists = BTreeSet::new();
    let mut solo = false;
    for l in numstat.lines() {
        let mut f = l.split('\t');
        let (Some(_added), Some(removed), Some(path)) = (f.next(), f.next(), f.next()) else {
            continue;
        };
        if !sorted_lines
            .iter()
            .any(|g| mason_landing::jsonunion::glob_match(g, path))
        {
            continue;
        }
        lists.insert(path.to_string());
        let removed: usize = removed.parse().unwrap_or(0);
        if plan::deletes_most(base_lines(path), removed) {
            solo = true;
        }
    }
    (lists, solo)
}

/// Join the project's queue and wait for the verdict. `None`: the task left the
/// step (cancelled, retried) while waiting.
pub fn submit_and_wait(c: &Ctx, head: &str) -> Option<Verdict> {
    let d = &c.d;
    let pid = c.project_id;
    // The commit the self-guard judged is the one that is pinned: a branch that moved since
    // (anyone who can write the shared `.git` can move it) is gated again, not landed (#2381).
    if let Some(v) = check_head_unmoved(c, head) {
        return Some(v);
    }
    // Numbered files must carry the task's own reserved numbers. Checked before the task
    // joins the queue, so a wrong number is sent back with the number to use, instead of
    // surfacing later as a fold conflict.
    if let Some(v) = check_numbers(c) {
        return Some(v);
    }
    if let Some(v) = check_markers(c) {
        return Some(v);
    }
    if let Some(v) = check_definition(c) {
        return Some(v);
    }
    if let Some(v) = check_content(c) {
        return Some(v);
    }
    if let Some(v) = check_dropped(c) {
        return Some(v);
    }
    if let Some(v) = check_append_only(c) {
        return Some(v);
    }
    d.landing.clear(pid, ENV_WAIT_KEY);
    let footprint = task_footprint(d, &c.project, c.task, head);
    let priority = d
        .world()
        .ok()
        .and_then(|w| w.tasks.get(&c.task).map(|t| t.priority))
        .unwrap_or(Priority::Normal);
    let wait = Wait {
        task: c.task,
        run: c.run,
        branch: c.branch.clone(),
        head: head.to_string(),
        rank: rank_of(priority, c.task),
        ready_at: landing_clock(d).saturating_sub(first_submit_age_s(d, c)),
        footprint,
    };
    crate::testing_pause::on_enter(d, pid, c.task);
    {
        let mut g = d.landing.lock();
        g.verdicts.remove(&c.task);
        g.heads.insert(c.task, head.to_string());
        let q = g.waiting.entry(pid).or_default();
        q.retain(|w| w.task != c.task);
        q.push(wait);
        if g.coordinators.insert(pid) {
            spawn_coordinator(d, pid);
        }
    }
    d.landing.wake();
    loop {
        let mut g = d.landing.lock();
        if let Some(v) = g.verdicts.remove(&c.task) {
            g.heads.remove(&c.task);
            return Some(v);
        }
        let in_step = !d.is_shutting_down()
            && matches!(d.world(), Ok(w) if w.open_run(c.task) == Some(c.run));
        if !in_step {
            if let Some(q) = g.waiting.get_mut(&pid) {
                q.retain(|w| w.task != c.task);
            }
            g.heads.remove(&c.task);
            return None;
        }
        let _ = d
            .landing
            .cv
            .wait_timeout(g, Duration::from_millis(400))
            .unwrap_or_else(|e| e.into_inner());
    }
}

/// The reason a step ends red when its branch moved after the self-guard approved `head`.
pub fn moved_after_gate(head: &str) -> String {
    format!(
        "the branch moved after the self-guard approved {}",
        mason_core::full_test::short(head)
    )
}

/// A task's branch must still be at the commit gated. Landing used to re-resolve the branch name
/// and pin whatever it pointed at (#2381). (The tree of that commit is not compared with the last
/// green test tree: the batch tests the merged tree, and a rebased head lands by design, #2495.)
fn check_head_unmoved(c: &Ctx, head: &str) -> Option<Verdict> {
    let repo = &c.project.path;
    if mason_landing::git::rev_parse(repo, &c.branch)
        .ok()
        .as_deref()
        != Some(head)
    {
        let reason = moved_after_gate(head);
        return Some(Verdict::SentBack {
            feedback: format!("{reason}. Submit it again; it will be gated again at its new head."),
            reason,
        });
    }
    None
}

/// The landing queue's clock, in seconds. It starts far from zero so that a task first
/// submitted before this daemon started can have a `ready_at` before the daemon's start.
/// The commit a lint tier ran clean on: every one of its suites ran to a pass (a skipped or
/// stopped suite proves nothing) and the tier had suites at all (R9).
fn lint_clean_sha(green: bool, clean: usize, total: usize, sha: Option<String>) -> Option<String> {
    if green && total > 0 && clean == total {
        sha
    } else {
        None
    }
}

/// The statuses to post on `head` before it is pushed to the base. A status belongs to a sha,
/// so it is posted only when the move is a fast-forward to the commit the tier ran on:
/// `mason/lint` where the lint tier ran clean on `head`, `mason/windows-check` where that
/// suite passed on it (R9).
fn lint_status_plan(
    head: &str,
    fast_forward: bool,
    lint_clean_at: Option<&str>,
    windows_clean_at: Option<&str>,
) -> Vec<&'static str> {
    let mut out = vec![];
    if !fast_forward || head.is_empty() {
        return out;
    }
    if lint_clean_at == Some(head) {
        out.push("mason/lint");
    }
    if windows_clean_at == Some(head) {
        out.push("mason/windows-check");
    }
    out
}

fn landing_clock(d: &Daemon) -> u64 {
    const BIAS_S: u64 = 1 << 32;
    BIAS_S + d.started.elapsed().as_secs()
}

/// How long ago the task first joined the queue for this landing run (0 for a first
/// submission, or when the store cannot say). A restart does not start its window over.
fn first_submit_age_s(d: &Daemon, c: &Ctx) -> u64 {
    let now = now_ms();
    let first = d
        .store
        .first_landing_submit(c.task.0, c.run.0, now)
        .unwrap_or(now);
    now.saturating_sub(first) / 1000
}

/// Test seam: failures a test makes the environment give, per repository and place (`"audit"`
/// for the pre-queue audit of a task's merges, `"lint"` for a batch's lint check). Nothing is set
/// outside tests; a set text is returned in place of the real step's result until it is cleared.
static INJECTED: Mutex<Vec<(PathBuf, String, String)>> = Mutex::new(Vec::new());

/// Make `at` of `repo` end with `text` (or, with `None`, clear it). Tests only.
pub fn inject_failure(repo: &Path, at: &str, text: Option<&str>) {
    let mut g = INJECTED.lock().unwrap_or_else(|e| e.into_inner());
    g.retain(|(r, a, _)| !(r == repo && a == at));
    if let Some(t) = text {
        g.push((repo.to_path_buf(), at.to_string(), t.to_string()));
    }
}

fn injected(repo: &Path, at: &str) -> Option<String> {
    let g = INJECTED.lock().unwrap_or_else(|e| e.into_inner());
    g.iter()
        .find(|(r, a, _)| r == repo && a == at)
        .map(|(_, _, t)| t.clone())
}

/// Like `injected`, but the text is used once: the first look takes it away (the base's build
/// at `"base"` gives no result once, and the retry then sees the real base).
fn injected_once(repo: &Path, at: &str) -> Option<String> {
    let mut g = INJECTED.lock().unwrap_or_else(|e| e.into_inner());
    let i = g.iter().position(|(r, a, _)| r == repo && a == at)?;
    Some(g.remove(i).2)
}

/// The alert key of a project whose batches wait for the environment.
const ENV_HOLD_KEY: &str = "environment-hold";
/// The alert key of a task's pre-queue check that waits for the environment.
const ENV_WAIT_KEY: &str = "environment-wait";

/// Whether a failure's text says the environment (git, GitHub, a node, the machine) gave no
/// answer, rather than the code being wrong. Such an end is waited out, not charged to a task
/// (decision 3127). A refused push credential is not one: the host's refusal has its own hold.
pub fn environment_failure(why: &str) -> bool {
    if git::auth_failure(why).is_some() {
        return false;
    }
    crate::remote::environmental(why).is_some()
        || why.contains("remote-environmental")
        || why.contains(crate::hostedcheck::OUTAGE_PREFIX)
        || why.contains("gave no result")
        || why.contains("for the environment")
        || why.contains("not for any task")
        || why.contains("no GitHub runner could take")
        || crate::jobs::environment_wait_ended(why)
}

/// The verdict for a pre-queue check that ended with `why`: a wait the environment cut short
/// keeps the task in landing (with an alert naming it); anything else fails as before.
fn check_ended(c: &Ctx, why: String) -> Verdict {
    if crate::jobs::environment_wait_ended(&why) {
        c.d.landing.raise(
            c.project_id,
            ENV_WAIT_KEY,
            "environment",
            &format!(
                "task #{} waits in landing: {why}; it is tried again shortly and nobody is blamed",
                c.task.0
            ),
        );
        return Verdict::Waiting(why);
    }
    Verdict::Failed(why)
}

/// A task that adds a stage note, exit script or decision record under a number that is
/// not one of its reserved numbers, or under a number the base already uses, goes back.
fn check_numbers(c: &Ctx) -> Option<Verdict> {
    let w = c.d.world().ok()?;
    let t = w.tasks.get(&c.task)?;
    let mine = c.d.numbers_of(t);
    if mine.exit.is_none() && mine.decision.is_none() {
        return None; // numbers were never reserved (a demo or an old task): nothing to hold it to
    }
    // A base that cannot be read now is waited for, not taken as having no numbered files.
    let read = crate::jobs::wait_out_environment(c, "reading the base's numbered files", || {
        Ok((
            crate::numbers::added_files(&c.project.path, &c.project.base_ref(), &c.branch)?,
            crate::numbers::base_paths(&c.project)?,
        ))
    });
    let (added, base) = match read {
        Ok(v) => v,
        Err(why) => return Some(check_ended(c, why)),
    };
    let bad = crate::numbers::check_added(&added, &base, &mine);
    if bad.is_empty() {
        return None;
    }
    let reason = format!(
        "uses numbers that are not its own: {}",
        bad.iter()
            .map(|v| v.to_string())
            .collect::<Vec<_>>()
            .join("; ")
    );
    Some(Verdict::SentBack {
        reason,
        feedback: crate::numbers::feedback(&bad),
    })
}

/// The names of the tests a fast tier's output says failed, read with the suite's own parser
/// (`fail_regex` for the regex parser). Empty when the parser finds none.
fn fast_failures(suite: &mason_testing::Suite, output: &str) -> Vec<String> {
    mason_testing::parse::parse(suite.parser, output, suite)
        .map(|r| r.failed_names())
        .unwrap_or_default()
}

/// A task whose branch adds unresolved merge conflict markers goes back, with the files and
/// lines, before it joins the queue. On 2026-11-13 one landed in `landing.rs` because nothing
/// read the text: testing was skipped and a batch that no suite verifies builds nothing.
fn check_markers(c: &Ctx) -> Option<Verdict> {
    let read = crate::jobs::wait_out_environment(
        c,
        "scanning the task's change for conflict markers",
        || crate::markers::added_since(&c.project.path, &c.project.base_ref(), &c.branch),
    );
    match read {
        Err(why) => Some(check_ended(c, why)),
        Ok(found) if found.is_empty() => None,
        Ok(found) => Some(Verdict::SentBack {
            reason: format!(
                "adds unresolved merge conflict markers: {}",
                crate::markers::places(&found)
            ),
            feedback: crate::markers::refusal(&found),
        }),
    }
}

/// A task whose own `.mason/mason.toml` does not validate goes back before it joins the queue
/// (task 3099); the batch re-checks the merged text.
fn check_definition(c: &Ctx) -> Option<Verdict> {
    let read = crate::jobs::wait_out_environment(
        c,
        "reading the task's definition change",
        || crate::defcheck::check_branch(&c.d, &c.project, &c.branch),
    );
    match read {
        Err(why) => Some(check_ended(c, why)),
        Ok(None) => None,
        Ok(Some(r)) => Some(Verdict::SentBack {
            reason: r.reason,
            feedback: r.feedback,
        }),
    }
}

/// A task whose branch adds a secret or an owner-banned word goes back before it joins the
/// queue. A list the owner wrote that cannot be read stops the landing: it is not skipped.
fn check_content(c: &Ctx) -> Option<Verdict> {
    let rules = crate::contentscan::Source::new(&c.d.cfg.config_dir, &c.project.id).rules();
    if !rules.problems.is_empty() {
        return Some(Verdict::Failed(format!(
            "the banned-word list cannot be applied: {}",
            rules.problems.join("; ")
        )));
    }
    let read = crate::jobs::wait_out_environment(
        c,
        "scanning the task's change for secrets and banned words",
        || {
            crate::contentscan::added_since(
                &rules,
                &c.project.path,
                &c.project.base_ref(),
                &c.branch,
            )
        },
    );
    match read {
        Err(why) => Some(check_ended(c, why)),
        Ok(scan) if scan.hits.is_empty() => None,
        Ok(scan) => Some(Verdict::SentBack {
            reason: format!(
                "adds a secret or a banned word: {}",
                crate::contentscan::places(&scan.hits)
            ),
            feedback: crate::contentscan::refusal(&scan.hits),
        }),
    }
}

/// The lines a task's submission says it removes on purpose (`change.json`).
pub fn removals_in(dir: &Path) -> Vec<Removal> {
    let v: serde_json::Value = std::fs::read_to_string(dir.join("change.json"))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default();
    v["removes"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|r| {
                    Some(Removal {
                        file: r["file"].as_str()?.to_string(),
                        line: r["line"].as_str()?.to_string(),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// A page on the git host for a task's landing: the batch's pull request or a failed check.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CiRef {
    pub label: String,
    pub url: String,
    pub kind: &'static str,
}

/// Only an http(s) URL is ever sent to a client to open.
fn is_web_url(u: &str) -> bool {
    let l = u.to_ascii_lowercase();
    (l.starts_with("https://") || l.starts_with("http://"))
        && !u.chars().any(|c| c.is_whitespace() || c.is_control())
}

/// Remember `links` for the task (`ci_links.json` in its directory), replacing an earlier
/// link with the same label. Links that are not http(s) are dropped.
pub fn record_ci_links(dir: &Path, links: &[CiRef]) {
    let mut all = ci_links_of(dir);
    for l in links.iter().filter(|l| is_web_url(&l.url)) {
        all.retain(|o| o.label != l.label);
        all.push(l.clone());
    }
    let v: Vec<serde_json::Value> = all
        .iter()
        .map(|l| serde_json::json!({"label": l.label, "url": l.url, "kind": l.kind}))
        .collect();
    let _ = std::fs::create_dir_all(dir);
    let _ = std::fs::write(
        dir.join("ci_links.json"),
        serde_json::Value::Array(v).to_string(),
    );
}

/// The links recorded for the task, oldest first.
pub fn ci_links_of(dir: &Path) -> Vec<CiRef> {
    let v: serde_json::Value = std::fs::read_to_string(dir.join("ci_links.json"))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default();
    v.as_array()
        .into_iter()
        .flatten()
        .filter_map(|e| {
            let url = e["url"].as_str()?;
            is_web_url(url).then(|| CiRef {
                label: e["label"].as_str().unwrap_or_default().to_string(),
                url: url.to_string(),
                kind: match e["kind"].as_str() {
                    Some("pull_request") => "pull_request",
                    Some("run") => "run",
                    _ => "check",
                },
            })
        })
        .collect()
}

/// The task's deliberate removals as lines for the task detail: empty when there are none.
pub fn removals_view(dir: &Path) -> String {
    let v: serde_json::Value = std::fs::read_to_string(dir.join("change.json"))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default();
    let mut s = String::new();
    for r in v["removes"].as_array().into_iter().flatten() {
        s.push_str(&format!(
            "\nremoves on purpose: {}: {} ({})",
            r["file"].as_str().unwrap_or("?"),
            r["line"].as_str().unwrap_or("?").trim(),
            r["reason"].as_str().unwrap_or("no reason")
        ));
    }
    s
}

/// What a red run showed, as far as a base red is judged by it: the red suites, the failing tests
/// each named, and, for a suite that names none (lint, a build), the first error line of its output.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RedShape {
    pub failed: BTreeSet<String>,
    pub failing: BTreeMap<String, Vec<String>>,
    pub errors: BTreeMap<String, String>,
}

impl RedShape {
    pub(crate) fn of(r: &crate::suites::OverRun) -> RedShape {
        RedShape {
            failed: r.failed.clone(),
            failing: r.failing.clone(),
            errors: r
                .failed
                .iter()
                .filter_map(|s| suite_error(&r.notes, s).map(|e| (s.clone(), e)))
                .collect(),
        }
    }
}

/// Did a suite of the batch prove nothing (a vacuous run: no test executed)? Such a red names no
/// test, so it cannot be compared with the base's (#2920).
pub fn red_is_vacuous(red: &RedShape) -> bool {
    red.failed.iter().any(|s| {
        red.failing.get(s).is_none_or(Vec::is_empty)
            && red
                .errors
                .get(s)
                .is_some_and(|e| e.contains("proved nothing"))
    })
}

/// Does every red suite of the batch reproduce at the base? Each must be red there and share a
/// failing test with the batch's; a suite that names none (vacuous, a build, a timeout) matches
/// nothing, so one such suite makes the whole red not the base's (#2920).
pub fn reproduces_at_base(
    batch: &RedShape,
    base_failed: &BTreeSet<String>,
    base_failing: &BTreeMap<String, Vec<String>>,
) -> bool {
    !batch.failed.is_empty()
        && batch.failed.iter().all(|s| {
            base_failed.contains(s)
                && batch.failing.get(s).is_some_and(|names| {
                    base_failing
                        .get(s)
                        .is_some_and(|tests| names.iter().any(|n| tests.contains(n)))
                })
        })
}

/// A run of the failing suites over a subset of the batch; with no member it is the base alone
/// (the base tip), the evidence of a base red.
#[derive(Clone, Debug, Default)]
pub struct BaseRun {
    /// The members the tree held (none: the base alone).
    pub subset: Vec<u64>,
    /// The log prefix of the run (`b1601-r1-bis2`).
    pub prefix: String,
    /// The GitHub run ids its checks ran as, read from the `.remote` files beside the logs.
    pub run_ids: Vec<String>,
    /// Read from an earlier result kept for the same base, not run now.
    pub cached: bool,
    pub green: bool,
    /// It ran to its end: not cut off at a time limit, and the network held.
    pub finished: bool,
    pub red: RedShape,
}

impl BaseRun {
    fn of(
        r: &crate::suites::OverRun,
        subset: &[u64],
        prefix: &str,
        log_dir: &Path,
        cached: bool,
    ) -> BaseRun {
        BaseRun {
            subset: subset.to_vec(),
            prefix: prefix.to_string(),
            run_ids: run_ids_of(log_dir, prefix),
            cached,
            green: r.green,
            finished: r.unfinished.is_empty() && r.timed_out.is_empty() && r.network.is_none(),
            red: RedShape::of(r),
        }
    }

    pub fn label(&self) -> String {
        let how = if self.cached {
            "an earlier result of "
        } else {
            ""
        };
        if self.run_ids.is_empty() {
            format!("{how}run {}", self.prefix)
        } else {
            format!(
                "{how}run {} (GitHub run {})",
                self.prefix,
                self.run_ids.join(", ")
            )
        }
    }
}

/// The GitHub run ids of the checks that ran under `prefix` (`<prefix>-*.remote`, `run_id=`).
fn run_ids_of(log_dir: &Path, prefix: &str) -> Vec<String> {
    let start = format!("{prefix}-");
    let mut ids: Vec<String> = std::fs::read_dir(log_dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| {
            let n = e.file_name().to_string_lossy().to_string();
            n.starts_with(&start) && n.ends_with(".remote")
        })
        .filter_map(|e| std::fs::read_to_string(e.path()).ok())
        .filter_map(|t| {
            t.lines()
                .find_map(|l| l.strip_prefix("run_id=").map(|v| v.trim().to_string()))
        })
        .filter(|v| !v.is_empty())
        .collect();
    ids.sort();
    ids.dedup();
    ids
}

/// Does this output line state an error (rather than narrate a build)?
fn looks_like_error(line: &str) -> bool {
    let l = line.to_ascii_lowercase();
    l.starts_with("error")
        || l.contains("error:")
        || l.contains("error[")
        || l.starts_with("diff in ")
        || l.starts_with("fail")
        || l.starts_with("not ok")
        || l.contains("panicked at")
        || l.contains("failed to ")
}

/// A line with its absolute paths cut to their last two components, so the same error read on a
/// runner (`/home/runner/work/x/x/crates/a/src/b.rs`) and on this machine is the same line.
fn normalize_error(line: &str) -> String {
    line.split_whitespace()
        .map(|tok| {
            let core = tok.trim_matches(|c: char| "\"'`,;:()".contains(c));
            // A member's added lines move the line numbers of the same error on the base
            // (`main.rs:337` in the batch is `main.rs:341` alone), so `:line[:col]` goes too.
            let mut core = core;
            while let Some((head, tail)) = core.rsplit_once(':') {
                if tail.is_empty() || !tail.chars().all(|c| c.is_ascii_digit()) {
                    break;
                }
                core = head;
            }
            if core.starts_with('/') {
                let parts: Vec<&str> = core.split('/').filter(|p| !p.is_empty()).collect();
                let keep = parts.len().saturating_sub(2);
                parts[keep..].join("/")
            } else if core.contains('/') || core.ends_with(".rs") {
                core.to_string()
            } else {
                tok.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// A line MASON writes itself about which tests a suite ran, not output of the suite.
fn is_selection_note(line: &str) -> bool {
    ["narrowed to", "the filtered pick", "skipped by", "not run,", "not selected"]
        .iter()
        .any(|p| line.starts_with(p))
}

/// A line the lint tier writes about a check it left out (`fmt: no Rust in this batch, ...`,
/// `clippy: already green on this tree ..., not run again`), not output of the lint command.
fn is_credit_note(line: &str) -> bool {
    ["fmt:", "clippy:", "conformance:"].iter().any(|p| line.starts_with(p))
        && (line.ends_with("no cargo lint run") || line.ends_with("not run again"))
}

/// The first error line of `suite`'s part of a run's notes (`<suite>: <output>`): the first line
/// that states an error, else the last line of its output, with the lint tier's own header
/// ("the batch is not lint clean ...") and its notes on checks it left out left out. `None` when
/// the notes say nothing of the suite.
/// What a repair that stayed red says: the red suites, the failing tests by name and the first
/// error lines of the output, with cargo's carriage-return progress lines dropped first.
pub(crate) fn still_red_detail(
    failed: &BTreeSet<String>,
    failing: &BTreeMap<String, Vec<String>>,
    notes: &[String],
) -> String {
    let text = notes.join("\n");
    let clean: Vec<&str> = text
        .lines()
        .map(|l| l.rsplit('\r').find(|s| !s.trim().is_empty()).unwrap_or(""))
        .map(str::trim_end)
        .filter(|l| !l.trim().is_empty() && !l.trim_start().starts_with("Building ["))
        .collect();
    let mut out: Vec<String> = Vec::new();
    if !failed.is_empty() {
        out.push(format!(
            "red: {}",
            failed.iter().cloned().collect::<Vec<_>>().join(", ")
        ));
    }
    for (suite, tests) in failing {
        out.push(format!("{suite}: {}", tests.join(", ")));
    }
    let errors: Vec<&str> = clean
        .iter()
        .copied()
        .filter(|l| looks_like_error(l.trim()))
        .take(5)
        .collect();
    if errors.is_empty() {
        out.extend(clean[clean.len().saturating_sub(12)..].iter().map(|l| l.to_string()));
    } else {
        out.extend(errors.iter().map(|l| l.to_string()));
    }
    out.join("\n")
}

fn suite_error(notes: &[String], suite: &str) -> Option<String> {
    let pre = format!("{suite}:");
    let lines: Vec<&str> = notes
        .iter()
        .filter_map(|n| n.strip_prefix(&pre))
        .flat_map(str::lines)
        .map(str::trim)
        .filter(|l| {
            !l.is_empty()
                && !l.starts_with("the batch is not lint clean")
                && !is_selection_note(l)
                && !is_credit_note(l)
        })
        .collect();
    if lines.is_empty() {
        return None;
    }
    lines
        .iter()
        .find(|l| looks_like_error(l))
        .or(lines.last())
        .map(|l| normalize_error(l))
}

/// Is `other` the batch's red: every red suite of the batch red in it, with all the batch's
/// failing tests among its own, or for a suite that names none the same first error line. `Ok`
/// says what matched, `Err` what did not.
fn matches_batch_red(batch: &RedShape, other: &RedShape) -> Result<String, String> {
    if batch.failed.is_empty() {
        return Err("the batch's red names no suite to compare with".to_string());
    }
    let mut matched = vec![];
    for s in &batch.failed {
        if !other.failed.contains(s) {
            return Err(format!("{s} is not red there"));
        }
        match batch.failing.get(s).filter(|t| !t.is_empty()) {
            Some(tests) => {
                let there = other.failing.get(s).map(Vec::as_slice).unwrap_or_default();
                if let Some(t) = tests.iter().find(|t| !there.contains(t)) {
                    return Err(format!("`{t}` of {s} fails in the batch but not there"));
                }
                matched.push(format!(
                    "{s}: the same failing test(s) {}",
                    tests.iter().take(5).cloned().collect::<Vec<_>>().join(", ")
                ));
            }
            None => match (batch.errors.get(s), other.errors.get(s)) {
                // A batch red with no failing test and no error line is unknown, not different.
                (None, _) => {
                    return Err(format!("the batch's red names no test or error in {s}"))
                }
                (Some(a), Some(b)) if a == b => {
                    matched.push(format!("{s}: the same first error `{a}`"))
                }
                (a, b) => {
                    return Err(format!(
                        "{s} is red there with a different first error: the batch's is `{}`, that run's `{}`",
                        a.map_or("none found", String::as_str),
                        b.map_or("none found", String::as_str)
                    ))
                }
            },
        }
    }
    Ok(matched.join("; "))
}

/// Is the batch's red the base's own? Only when the latest finished run of the failing suites on
/// the base alone (a run with no member) is red the way the batch is ([`matches_batch_red`]). A base alone
/// that is green, or whose run never finished, or that fails another way, proves nothing: the red
/// is the batch's. `Ok` is the evidence for the note and the freeze reason, `Err` why there is
/// none.
pub fn base_proof(batch: &RedShape, runs: &[BaseRun]) -> Result<String, String> {
    let bases: Vec<&BaseRun> = runs.iter().filter(|r| r.subset.is_empty()).collect();
    let Some(last) = bases.iter().rev().find(|r| r.finished) else {
        return Err(if bases.is_empty() {
            "no run of the failing suites on the base alone was made".to_string()
        } else {
            format!(
                "the run of the failing suites on the base alone did not finish ({})",
                bases
                    .iter()
                    .map(|r| r.label())
                    .collect::<Vec<_>>()
                    .join("; ")
            )
        });
    };
    let at = last.label();
    if last.green {
        return Err(format!(
            "the failing suites are green on the base alone ({at})"
        ));
    }
    match matches_batch_red(batch, &last.red) {
        Ok(matched) => Ok(format!("{at}: {matched}")),
        Err(why) => Err(format!("on the base alone ({at}): {why}")),
    }
}

/// Why a split run came out as it did, in a line, for the batch's detail (#1568).
fn split_why(red: bool, source: &str, notes: Option<&[String]>) -> String {
    let first = notes
        .and_then(|n| n.first())
        .map(|n| n.lines().next().unwrap_or_default().trim().to_string())
        .filter(|n| !n.is_empty());
    match (red, first) {
        (true, Some(n)) => format!("red ({source}): {n}"),
        (true, None) => format!("red ({source})"),
        (false, _) => format!("green ({source})"),
    }
}

/// One run of a split batch's search: the tasks it held and what failed (s394).
type SplitRun = (Vec<u64>, Vec<String>);

/// What a search for the culprit needs to land a half that passed while it goes on (#1396):
/// the heads the batch tested, and what to tell once a half is on the base (its tasks, the
/// commit that promoted them, the base it was pushed onto).
type EarlyLand<'a> = (
    &'a HashMap<u64, String>,
    &'a mut dyn FnMut(&[u64], String, String),
);

/// What a red round of the whole batch proved green over the union, for the finish run of a
/// sub-batch (P3): the suites a sub-batch need not run again because they ran to the end over a
/// tree that held all its tasks, and did not fail there. Granularity is the suite, not the test:
/// a suite that is red in the round is proven only when the red tests were named, the run
/// finished and the suite does not stop at its first failing binary, and then only for its
/// other tests; the red tests themselves are the probe's.
#[derive(Clone, Debug, Default)]
struct Ledger {
    /// Suites of the round that ran and had no red.
    green: BTreeSet<String>,
    /// Red suites whose tests other than the red ones all ran green.
    except_r: BTreeSet<String>,
    /// The red was in CI jobs alone (the local suites and lint were green), so CI's other jobs
    /// are proven too.
    ci: bool,
}

impl Ledger {
    /// Split a sub-batch's selection `own` into what it still has to run and what the round
    /// proved. `ran`: the suites its probe ran whole over its own pick; `only_r`: the probe ran
    /// the red tests (or lint) alone.
    fn split(&self, own: &[String], ran: &[String], only_r: bool) -> (Vec<String>, Vec<String>) {
        let (mut left, mut proven) = (vec![], vec![]);
        for n in own {
            if self.green.contains(n) || ran.contains(n) || (only_r && self.except_r.contains(n)) {
                proven.push(n.clone());
            } else {
                left.push(n.clone());
            }
        }
        (left, proven)
    }
}

/// The red round a split follows, as `pin_red` needs it to build its [`Ledger`].
struct RedRound<'a> {
    vr: &'a crate::suites::OverRun,
    /// The suites the round selected.
    suites: &'a [String],
    /// The round was itself a re-check narrowed after an earlier split (#2262): what it ran is
    /// not the union's own pick, so it proves nothing for a sub-batch.
    delta: bool,
}

/// The extra integration worktrees and branches of a split's side-by-side probes: detached and
/// deleted when the search ends, however it ends (the batch's own are cleaned by the batch).
struct ExtraWorktrees<'a> {
    repo: &'a Path,
    lock: &'a crate::daemon::RepoLock,
    items: Vec<(PathBuf, String)>,
}

impl Drop for ExtraWorktrees<'_> {
    fn drop(&mut self) {
        let _g = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        for (wt, branch) in &self.items {
            if wt.join(".git").exists() {
                let _ = git::run(wt, &["checkout", "--detach", "--quiet"]);
            }
            let _ = git::run(self.repo, &["branch", "-D", branch]);
        }
    }
}

/// Who settled a red batch first, the fix leg or the search (decision 3274).
#[derive(Clone, Debug, PartialEq, Eq)]
enum Race {
    Open,
    /// The leg's repair was verified green: the whole batch lands with this commit.
    FixWon(String),
    /// The search parked someone, raised the base, or landed a half early: its answer stands.
    SearchCommitted,
}

/// The verdict cell of a fix race: the first side to leave `Open` wins.
struct RaceCell {
    state: Mutex<Race>,
    /// Asks the leg to stop (the search won, or the batch is being left).
    stop: std::sync::atomic::AtomicBool,
    /// Set when the leg's thread is over.
    done: Mutex<bool>,
    done_cv: Condvar,
    /// What the leg did, for the batch's note.
    notes: Mutex<Vec<String>>,
    /// The interaction pair a fixer named (`Needs a decision: #A and #B`).
    pair: Mutex<Option<(u64, u64)>>,
    began: Instant,
    /// Probes of the search that ended before the verdict (for the record).
    probes: std::sync::atomic::AtomicUsize,
}

impl RaceCell {
    fn new() -> RaceCell {
        RaceCell {
            state: Mutex::new(Race::Open),
            stop: Default::default(),
            done: Mutex::new(false),
            done_cv: Condvar::new(),
            notes: Default::default(),
            pair: Default::default(),
            began: Instant::now(),
            probes: Default::default(),
        }
    }

    /// The leg's verified win. True when it is the first to settle.
    fn fix_wins(&self, head: &str) -> bool {
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if *s == Race::Open {
            *s = Race::FixWon(head.to_string());
            true
        } else {
            matches!(&*s, Race::FixWon(h) if h == head)
        }
    }

    /// The search's answer (or a half landing early). True when the search's answer stands;
    /// false when the fix had already won. The leg is stopped when the search stands.
    fn search_commits(&self) -> bool {
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        match &*s {
            Race::Open => {
                *s = Race::SearchCommitted;
                self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
                true
            }
            Race::SearchCommitted => true,
            Race::FixWon(_) => false,
        }
    }

    fn fix_head(&self) -> Option<String> {
        match &*self.state.lock().unwrap_or_else(|e| e.into_inner()) {
            Race::FixWon(h) => Some(h.clone()),
            _ => None,
        }
    }

    fn search_won(&self) -> bool {
        *self.state.lock().unwrap_or_else(|e| e.into_inner()) == Race::SearchCommitted
    }

    fn stop(&self) {
        self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
    }

    fn stopped(&self) -> bool {
        self.stop.load(std::sync::atomic::Ordering::SeqCst)
    }

    fn note(&self, line: impl Into<String>) {
        self.notes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(line.into());
    }

    fn notes(&self) -> Vec<String> {
        self.notes.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn finish(&self) {
        *self.done.lock().unwrap_or_else(|e| e.into_inner()) = true;
        self.done_cv.notify_all();
    }

    /// Wait until the leg's thread is over or `limit` passes. True when it is over.
    fn wait_done(&self, limit: Duration) -> bool {
        let g = self.done.lock().unwrap_or_else(|e| e.into_inner());
        let (g, _) = self
            .done_cv
            .wait_timeout_while(g, limit, |done| !*done)
            .unwrap_or_else(|e| e.into_inner());
        *g
    }
}

/// The fix leg of a race, on the batch's side: told to stop when dropped, however the round ends
/// (a re-assembly, a departed member, a yield). Its thread is not waited for: it may be inside a
/// verification, and ends by itself at its next check, cleaning up its own worktree.
struct RaceLeg {
    cell: Arc<RaceCell>,
    /// When the leg began: its `fix_timeout` runs from here.
    began: Instant,
}

impl Drop for RaceLeg {
    fn drop(&mut self) {
        self.cell.stop();
    }
}

/// The trailers the daemon amends into a race repair before the gate: the batch, its members and
/// the red, so the commit says on whose behalf it landed.
fn race_trailers(batch_id: u64, members: &[u64], signature: &str) -> String {
    let members = members
        .iter()
        .map(|m| format!("#{m}"))
        .collect::<Vec<_>>()
        .join(", ");
    let red = signature.split_whitespace().collect::<Vec<_>>().join(" ");
    format!("Landing-Batch: {batch_id}\nLanding-Members: {members}\nLanding-Red: {red}")
}

/// `message` with `trailers` at its end: in its trailer block when it ends with one (the
/// sign-off), else in a paragraph of their own.
fn with_trailers(message: &str, trailers: &str) -> String {
    let message = message.trim_end();
    let is_trailer_block = |para: &str| {
        !para.is_empty()
            && para.lines().all(|l| {
                l.split_once(": ")
                    .is_some_and(|(k, _)| !k.is_empty() && !k.contains(' '))
            })
    };
    match message.rsplit_once("\n\n") {
        Some((_, last)) if is_trailer_block(last) => format!("{message}\n{trailers}\n"),
        _ => format!("{message}\n\n{trailers}\n"),
    }
}

/// The two task ids of a `Needs a decision: #A and #B` line.
fn decision_pair(text: &str) -> Option<(u64, u64)> {
    let lower = text.to_ascii_lowercase();
    let rest = &text[lower.find("needs a decision:")? + "needs a decision:".len()..];
    let mut ids = rest
        .split(|c: char| !c.is_ascii_digit() && c != '#')
        .filter_map(|w| w.strip_prefix('#'))
        .filter_map(|w| w.parse::<u64>().ok());
    Some((ids.next()?, ids.next()?))
}

/// What the leg's thread owns: a copy of everything the repair needs, so the thread outlives
/// the borrows of the ladder.
struct RaceInputs {
    def: mason_definition::Definition,
    asm: Assembled,
    active: Vec<BatchTask>,
    suites: Vec<String>,
    red: crate::suites::OverRun,
    log_dir: PathBuf,
    int_wt: PathBuf,
    int_branch: String,
    batch_id: u64,
    round: usize,
    fix_attempts: usize,
    failed_before: Vec<(String, String)>,
    signature: String,
    floor: bool,
    /// The CI links and lint places of the red, as the session's context names them.
    links: String,
    lint: String,
}

/// A copy of what a red run said that the repair needs.
fn red_copy(r: &crate::suites::OverRun) -> crate::suites::OverRun {
    crate::suites::OverRun {
        green: false,
        failed: r.failed.clone(),
        notes: r.notes.clone(),
        failing: r.failing.clone(),
        unfinished: r.unfinished.clone(),
        network: r.network.clone(),
        timed_out: r.timed_out.clone(),
        ..Default::default()
    }
}

/// Whether `result` is red in something `red` was not: a suite, or a failing test of a suite.
fn newly_red(result: &crate::suites::OverRun, red: &crate::suites::OverRun) -> bool {
    result.failed.iter().any(|s| !red.failed.contains(s))
        || result.failing.iter().any(|(s, tests)| {
            tests.iter().any(|t| {
                !red.failing
                    .get(s)
                    .is_some_and(|known| known.iter().any(|k| k == t))
            })
        })
}

/// A sub-batch that was green on its probe: the tree probed, what the probe ran besides the red
/// tests, and whether it ran only those (or lint).
#[derive(Clone)]
struct Green {
    a: Assembled,
    ran: Vec<String>,
    only_r: bool,
}

/// A subset of a red batch, assembled in a worktree and ready to run (#702).
struct SplitJob {
    subset: Vec<u64>,
    a: mason_landing::batch::Assembled,
    run_key: String,
    run_filter: String,
    prefix: String,
    wt: PathBuf,
}

/// What preparing a subset came to: its answer already (`red`, with the notes of an earlier red
/// run), or a job to run.
enum Prep {
    Done(bool, Option<Vec<String>>, Option<Box<red_tests::Report>>),
    Run(Box<SplitJob>),
}

/// How many dropped-line audits run at once across the daemon. Right after a takeover every
/// waiting landing job audits its branch; unbounded, that was most of masond's busy time.
const DROPPED_AUDITS_AT_ONCE: usize = 2;

/// A counting semaphore that never holds a lock while a caller waits for a permit.
struct Gate {
    max: usize,
    held: Mutex<usize>,
    freed: Condvar,
}

/// A permit of a [`Gate`], given back on drop.
struct Permit<'a>(&'a Gate);

impl Gate {
    const fn new(max: usize) -> Gate {
        Gate {
            max,
            held: Mutex::new(0),
            freed: Condvar::new(),
        }
    }

    /// A permit, waiting up to `wait` for one.
    fn acquire_within(&self, wait: Duration) -> Option<Permit<'_>> {
        let end = Instant::now() + wait;
        let mut held = self.held.lock().unwrap_or_else(|e| e.into_inner());
        while *held >= self.max {
            let left = end.checked_duration_since(Instant::now())?;
            held = self
                .freed
                .wait_timeout(held, left)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
        *held += 1;
        Some(Permit(self))
    }
}

impl Drop for Permit<'_> {
    fn drop(&mut self) {
        *self.0.held.lock().unwrap_or_else(|e| e.into_inner()) -= 1;
        self.0.freed.notify_one();
    }
}

static DROPPED_AUDITS: Gate = Gate::new(DROPPED_AUDITS_AT_ONCE);

/// What an audit's answer depends on: the resolved tips, the declared removals and the
/// rules. Bump `AUDIT_RULES` when the audit's logic changes, so older answers are dropped.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct AuditKey {
    repo: PathBuf,
    head: String,
    base: String,
    removes: Vec<(String, String)>,
}

const AUDIT_RULES: u64 = 1;
const AUDIT_MEMORY_MAX: usize = 512;

fn audit_memory() -> &'static Mutex<HashMap<AuditKey, Vec<audit::Dropped>>> {
    static M: std::sync::OnceLock<Mutex<HashMap<AuditKey, Vec<audit::Dropped>>>> =
        std::sync::OnceLock::new();
    M.get_or_init(Default::default)
}

fn audit_file_json(key: &AuditKey, dropped: &[audit::Dropped]) -> serde_json::Value {
    let pairs = |v: &mut dyn Iterator<Item = (&str, &str)>| {
        v.map(|(f, l)| serde_json::json!({"file": f, "line": l}))
            .collect::<Vec<_>>()
    };
    serde_json::json!({
        "rules": AUDIT_RULES,
        "head": key.head,
        "base": key.base,
        "removes": pairs(&mut key.removes.iter().map(|(f, l)| (f.as_str(), l.as_str()))),
        "dropped": pairs(&mut dropped.iter().map(|d| (d.file.as_str(), d.line.as_str()))),
    })
}

/// The persisted answer in `dir`, if it was made for exactly `key`.
fn read_audit_file(dir: &Path, key: &AuditKey) -> Option<Vec<audit::Dropped>> {
    let v: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join("dropped-audit.json")).ok()?)
            .ok()?;
    let list = |k: &str| -> Option<Vec<(String, String)>> {
        v[k].as_array()?
            .iter()
            .map(|r| {
                Some((
                    r["file"].as_str()?.to_string(),
                    r["line"].as_str()?.to_string(),
                ))
            })
            .collect()
    };
    let same = v["rules"].as_u64() == Some(AUDIT_RULES)
        && v["head"].as_str() == Some(key.head.as_str())
        && v["base"].as_str() == Some(key.base.as_str())
        && list("removes")? == key.removes;
    same.then(|| {
        list("dropped").map(|l| {
            l.into_iter()
                .map(|(file, line)| audit::Dropped { file, line })
                .collect()
        })
    })?
}

fn write_audit_file(dir: &Path, key: &AuditKey, dropped: &[audit::Dropped]) {
    if !dir.is_dir() {
        return;
    }
    let tmp = dir.join(format!("dropped-audit.json.{}.tmp", std::process::id()));
    let text = audit_file_json(key, dropped).to_string();
    if std::fs::write(&tmp, text).is_ok()
        && std::fs::rename(&tmp, dir.join("dropped-audit.json")).is_err()
    {
        let _ = std::fs::remove_file(&tmp);
    }
}

fn resolve_commit(repo: &Path, rev: &str) -> Result<String, git::GitError> {
    git::run(
        repo,
        &["rev-parse", "--verify", &format!("{rev}^{{commit}}")],
    )
}

/// The lines the base landed that each merge of it into the task's branch lost, less what
/// the task declares under `removes` (decision 0117). At most [`DROPPED_AUDITS_AT_ONCE`] run
/// at once; an answer already known for the same tips and removals is not worked out again.
fn dropped_in_merges(c: &Ctx, removes: &[Removal]) -> Result<Vec<audit::Dropped>, String> {
    let (repo, base_ref) = (&c.project.path, c.project.base_ref());
    let dir = c.d.task_dir(c.task);
    if let Some(e) = injected(repo, "audit") {
        return Err(e);
    }
    crate::jobs::wait_out_environment(c, "auditing the task's merges with the base", || {
        dropped_audited(repo, &base_ref, &c.branch, removes, Some(&dir), || {
            // Waiting holds no lock, and ends when the daemon stops or the step is superseded
            // (the caller's wait then says so).
            loop {
                if let Some(p) = DROPPED_AUDITS.acquire_within(Duration::from_millis(500)) {
                    return Ok(p);
                }
                if !crate::jobs::step_open(c) {
                    return Err(git::GitError {
                        args: vec!["dropped-line audit".into()],
                        code: None,
                        stderr: "waiting for an audit slot".into(),
                        timed_out: true,
                    });
                }
            }
        })
    })
}

/// [`dropped_in_merges`] for a branch of `repo`: each merge of a base commit into it, audited
/// against its head. Also run when the agent submits (s1338).
pub fn dropped_in_branch(
    repo: &std::path::Path,
    base_ref: &str,
    branch: &str,
    removes: &[Removal],
) -> Result<Vec<audit::Dropped>, git::GitError> {
    dropped_audited(repo, base_ref, branch, removes, None, || Ok(()))
}

/// The audit's answer is a pure function of the two commits' histories and `removes`, so it
/// is kept by their resolved ids (never by ref name): in memory, and in `dir` so a takeover
/// finds it. Only successful answers are kept. `permit` is taken only when the audit must
/// run, and held for its length.
fn dropped_audited<P>(
    repo: &Path,
    base_ref: &str,
    branch: &str,
    removes: &[Removal],
    dir: Option<&Path>,
    permit: impl FnOnce() -> Result<P, git::GitError>,
) -> Result<Vec<audit::Dropped>, git::GitError> {
    let (head, base) = (
        resolve_commit(repo, branch)?,
        resolve_commit(repo, base_ref)?,
    );
    let key = AuditKey {
        repo: repo.to_path_buf(),
        head,
        base,
        removes: removes
            .iter()
            .map(|r| (r.file.clone(), r.line.clone()))
            .collect(),
    };
    let known = audit_memory()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&key)
        .cloned()
        .or_else(|| dir.and_then(|d| read_audit_file(d, &key)));
    if let Some(found) = known {
        return Ok(found);
    }
    let _held = permit()?;
    let found = dropped_in_branch_uncached(repo, &key.base, &key.head, removes)?;
    {
        let mut m = audit_memory().lock().unwrap_or_else(|e| e.into_inner());
        if m.len() >= AUDIT_MEMORY_MAX {
            m.clear();
        }
        m.insert(key.clone(), found.clone());
    }
    if let Some(d) = dir {
        write_audit_file(d, &key, &found);
    }
    Ok(found)
}

fn dropped_in_branch_uncached(
    repo: &std::path::Path,
    base_ref: &str,
    branch: &str,
    removes: &[Removal],
) -> Result<Vec<audit::Dropped>, git::GitError> {
    let reader = audit::FileReader::new(repo);
    let revs = git::run(
        repo,
        &[
            "rev-list",
            "--merges",
            "--first-parent",
            "--parents",
            &format!("{base_ref}..{branch}"),
        ],
    )?;
    // The newest base commit the branch has merged (the walk is newest first): lines the base
    // removed up to it are the base's doing even if it restored them since (#2132).
    let last = revs
        .lines()
        .flat_map(|l| {
            l.split_whitespace()
                .skip(2)
                .map(String::from)
                .collect::<Vec<_>>()
        })
        .find(|b| git::is_ancestor(repo, b, base_ref));
    let mut found: Vec<audit::Dropped> = vec![];
    for line in revs.lines() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        let Some((&p1, others)) = parts.get(1..).and_then(<[&str]>::split_first) else {
            continue;
        };
        for b in others {
            if !git::is_ancestor(repo, b, base_ref) {
                continue;
            }
            let mb = git::run(repo, &["merge-base", p1, b])?;
            for d in audit::audit_since_with(
                &reader,
                repo,
                &mb,
                b,
                p1,
                Some(base_ref),
                last.as_deref(),
                branch,
                removes,
            )? {
                if !found.contains(&d) {
                    found.push(d);
                }
            }
        }
    }
    Ok(found)
}

/// Undeclared dropped lines that the task's merge replaced in place, as a block for the
/// review step to settle; `None` when there are none (or they cannot be read now: the
/// landing audit still sends a task back for them).
pub fn replaced_for_review(c: &Ctx) -> Option<String> {
    let repo = &c.project.path;
    let dropped = dropped_in_merges(c, &removals_in(&c.d.task_dir(c.task))).ok()?;
    if dropped.is_empty() {
        return None;
    }
    let mut pairs = vec![];
    for d in &dropped {
        // The merge's diff against the base the line came from is read per line's merge,
        // so a pair is taken against the base tip: that is what the task would land on.
        let one = audit::replacements(
            repo,
            &c.project.base_ref(),
            &c.branch,
            std::slice::from_ref(d),
        )
        .ok()?;
        pairs.extend(one);
    }
    (!pairs.is_empty()).then(|| audit::review_block(&pairs))
}

/// A merge of the base in the task's own branch must have kept every line the base had
/// landed (decision 0117). Each merge of a base commit is audited against the branch's head.
fn check_dropped(c: &Ctx) -> Option<Verdict> {
    let removes = removals_in(&c.d.task_dir(c.task));
    let dropped = match dropped_in_merges(c, &removes) {
        Ok(v) => v,
        Err(why) => return Some(check_ended(c, why)),
    };
    if dropped.is_empty() {
        return None;
    }
    let repo = &c.project.path;
    let mut pairs = vec![];
    for d in dropped.iter().take(audit::MAX_LISTED) {
        if let Ok(one) = audit::replacements(
            repo,
            &c.project.base_ref(),
            &c.branch,
            std::slice::from_ref(d),
        ) {
            pairs.extend(one);
        }
    }
    Some(Verdict::SentBack {
        reason: audit::reason(&dropped),
        feedback: audit::feedback_with(&dropped, &pairs),
    })
}

/// The first way `new_rev` breaks an `append_only` file against `old_rev`, as `(path, what)`.
pub fn append_only_violation(
    repo: &Path,
    paths: &[String],
    old_rev: &str,
    new_rev: &str,
) -> Result<Option<(String, String)>, git::GitError> {
    let read = |rev: &str, path: &str| -> Result<String, git::GitError> {
        // A file absent at that revision reads as empty.
        let spec = format!("{rev}:{path}");
        if git::ok(repo, &["cat-file", "-e", &spec]) {
            git::run(repo, &["show", &spec])
        } else {
            Ok(String::new())
        }
    };
    for path in paths {
        let (old, new) = (read(old_rev, path)?, read(new_rev, path)?);
        if old == new {
            continue;
        }
        if let Some(what) = mason_landing::appendonly::first_violation(&old, &new) {
            return Ok(Some((path.clone(), what)));
        }
    }
    Ok(None)
}

fn append_only_feedback(path: &str, what: &str) -> String {
    format!(
        "`{path}` may only grow: the lines the base has must stay first and unchanged. In your change, {what}. Restore the base's lines and add yours after them."
    )
}

/// A task that rewrites an `append_only` file (the migration lock) goes back with the first
/// differing line, before it joins the queue (task 2373).
fn check_append_only(c: &Ctx) -> Option<Verdict> {
    let cfg = load_config(&c.d, c.project_id).ok()?;
    if cfg.append_only.is_empty() {
        return None;
    }
    let (repo, base_ref) = (&c.project.path, c.project.base_ref());
    let read = crate::jobs::wait_out_environment(
        c,
        "checking the task's append-only files against the base",
        || {
            let mb = git::run(repo, &["merge-base", &base_ref, &c.branch])?;
            append_only_violation(repo, &cfg.append_only, mb.trim(), &c.branch)
        },
    );
    match read {
        Err(why) => Some(check_ended(c, why)),
        Ok(None) => None,
        Ok(Some((path, what))) => Some(Verdict::SentBack {
            reason: format!("rewrites the append-only file {path}: {what}"),
            feedback: append_only_feedback(&path, &what),
        }),
    }
}

/// A running or waiting task has a fixed head. Otherwise use only an accepted submission,
/// never a branch tip that may already contain new development.
pub(crate) fn submitted_head(d: &Daemon, task: TaskId) -> Option<String> {
    d.landing
        .head_of(task)
        .or_else(|| {
            let bytes = std::fs::read(d.task_dir(task).join("change.json")).ok()?;
            let change: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
            Some(change["head"].as_str()?.to_owned())
        })
        .filter(|h| !h.trim().is_empty())
}

pub(crate) fn force_status(
    d: &Daemon,
    task: TaskId,
    now: u64,
) -> Option<(mason_store::ForceMark, &'static str, Option<u64>)> {
    let mark = d.store.force_mark(task.0).ok()??;
    let (state, left) = match mark.expires_at {
        Some(end) if end <= now => ("expired", None),
        Some(end) if submitted_head(d, task).is_some_and(|h| mark.live_for(&h, now)) => {
            ("live", Some(end - now))
        }
        _ => ("stale", None),
    };
    Some((mark, state, left))
}

pub(crate) fn force_stop(d: &Daemon, task: TaskId) -> bool {
    d.store.landing_flag(task.0).ok().flatten().as_deref() == Some("force")
        && submitted_head(d, task).is_some_and(|head| forced_at(d, task, &head))
}

/// Is the task forced at the head it waits with? A mark that is bound to another head, has
/// expired or predates the binding does not count (#2391).
fn forced_at(d: &Daemon, task: TaskId, head: &str) -> bool {
    d.store.force_for(task.0, head, now_ms()).unwrap_or(false)
}

/// The landing flag of a waiting task: a `force` mark that does not count is dropped and read
/// as no flag.
fn flag_of(d: &Daemon, w: &Wait) -> Option<String> {
    let flag = d.store.landing_flag(w.task.0).ok().flatten();
    if flag.as_deref() == Some("force") && !forced_at(d, w.task, &w.head) {
        let _ = d.store.clear_force(w.task.0, Some((&w.head, now_ms())));
        return None;
    }
    flag
}

pub(crate) fn deliver(d: &Arc<Daemon>, task: TaskId, v: Verdict) {
    if matches!(v, Verdict::Landed | Verdict::FixedForward(_)) {
        let _ = crate::proposals::file_follow_up(d, task);
    }
    // A task that leaves landing without landing keeps no force mark (#2391).
    if !matches!(v, Verdict::Landed | Verdict::Held) {
        let _ = d.store.clear_force(task.0, None);
    }
    {
        let mut g = d.landing.lock();
        g.owed.remove(&task);
        g.deferrals.remove(&task);
        if !matches!(v, Verdict::Held | Verdict::Waiting(_)) {
            g.semantic_pending.remove(&task);
        }
        g.verdicts.insert(task, v);
    }
    d.landing.wake();
}

/// At daemon start, for every registered project (paused or not): the batches a dead daemon
/// left unfinished are abandoned, their step hosts stopped and their tasks told they wait to
/// land again. A project's coordinator starts only when a task submits to land, and a paused
/// project's land step never does, so doing this on the coordinator's first pass left such a
/// batch unfinished for the whole pause (#2014).
pub fn abandon_left_behind(d: &Arc<Daemon>) {
    for p in d.projects().into_values() {
        abandon_project_left_behind(d, p.id.as_str());
    }
}

/// One project's share of [`abandon_left_behind`]: the dead batch's tasks show that they wait to
/// land again. A batch that cannot be reopened is abandoned here; the rest are reopened or
/// abandoned by `reopen::on_start` in the coordinator's first pass (#2033).
fn abandon_project_left_behind(d: &Arc<Daemon>, pid: &str) {
    {
        for b in d.store.batches(Some(pid), 50).unwrap_or_default() {
            if b.finished_at.is_none() {
                let tasks: Vec<u64> = b
                    .tasks
                    .split(',')
                    .filter_map(|t| t.trim().parse().ok())
                    .collect();
                let _ = d.store.set_progress_message(
                    &tasks,
                    &format!(
                        "waiting to land again (batch #{} stopped for an update; its results are kept)",
                        b.id
                    ),
                );
            }
        }
    }
    crate::reopen::abandon_unreopenable(d, pid, now_ms());
}

// ---- the coordinator ----------------------------------------------------------------

fn spawn_coordinator(d: &Arc<Daemon>, pid: ProjectId) {
    let name = d.project(pid).map_or("?".into(), |p| p.id.clone());
    let mut first = true;
    let mut last = Instant::now();
    // A panic in a pass is caught by the loop and the next pass goes on; if the thread
    // could end, `coordinators` would still name it and no coordinator would ever run
    // again for this project.
    crate::bg::spawn_loop(d, format!("landing-{name}"), move |weak| {
        coordinate(weak, pid, &mut first, &mut last)
    });
}

/// One pass of the coordinator. `false` when the daemon is gone.
fn coordinate(
    weak: &crate::bg::LoopOwner,
    pid: ProjectId,
    first: &mut bool,
    last: &mut Instant,
) -> bool {
    let Some(d) = weak.upgrade() else {
        return false;
    };
    if std::mem::take(first) {
        // Batches from a daemon that died were abandoned at start (`abandon_left_behind`);
        // repeated here for a project registered since.
        if let Some(p) = d.project(pid) {
            abandon_project_left_behind(&d, p.id.as_str());
            // A batch that was in its first verification is offered for reopening when its tasks
            // rejoin the queue (#2033); the others are abandoned, their results thrown away and
            // their step hosts stopped, which would otherwise run on for ever holding test worlds.
            crate::reopen::on_start(&d, pid, &p.id);
            let _ = d
                .store
                .prune_batch_runs(now_ms().saturating_sub(2 * 24 * 3600 * 1000));
            let _ = d
                .store
                .prune_conflict_predictions(now_ms().saturating_sub(7 * 24 * 3600 * 1000));
            sweep_integration(&d, pid);
            remove_refs(&d, pid, None, None, &[]);
        }
    }
    release_finished_integration(&d, pid);
    crate::testing_pause::refresh(&d, pid);
    d.crash.panic_point("coordinator");
    let seen = d.landing.lock().gen;
    let (queue_len, wait) = form_and_start(&d, pid, last);
    record_queue_waits(&d, pid);
    let timeout = if queue_len == 0 {
        Duration::from_secs(5)
    } else {
        wait.unwrap_or(Duration::from_secs(1))
            .clamp(Duration::from_millis(50), Duration::from_secs(5))
    };
    let landing = d.landing.clone();
    let shutdown = d.shutdown.clone();
    // The final outside Arc may be dropped here. Drop it before taking the
    // landing lock, which Daemon::drop also takes to wake this wait.
    drop(d);
    let g = landing.lock();
    if g.gen == seen && !shutdown.stopped() {
        let _ = landing
            .cv
            .wait_timeout(g, timeout)
            .unwrap_or_else(|e| e.into_inner());
    }
    !shutdown.stopped()
}

/// Why a queued task is not in a batch, in words for the `landing` wait. Reads only.
fn queue_wait_text(d: &Daemon, pid: ProjectId, w: &Wait) -> String {
    let pname = d.project(pid).map(|p| p.id.clone()).unwrap_or_default();
    if let Some(f) = d
        .store
        .freezes()
        .ok()
        .and_then(|v| v.into_iter().find(|f| f.project == pname))
    {
        if f.fix_task != Some(w.task.0) && held_by_freeze(d, pid, &f, w) {
            return match f.fix_task {
                Some(n) => format!("frozen by {} (fix #{n})", f.reason),
                None => format!("frozen by {}", f.reason),
            };
        }
    }
    if let Some(h) = d.landing.post_land_hold(pid) {
        return match h.fix {
            Some(n) => format!("held after a red post-land run: {} (fix #{n})", h.reason),
            None => format!("held after a red post-land run: {}", h.reason),
        };
    }
    let open: Vec<(u64, String)> = d
        .store
        .batches(Some(&pname), 50)
        .unwrap_or_default()
        .into_iter()
        .filter(|b| b.finished_at.is_none())
        .map(|b| (b.id, b.phase))
        .collect();
    wait_text(&open, &d.landing.red_batches(pid))
}

/// The wait of a queued task, given the unfinished batches and those of them that are red.
fn wait_text(open: &[(u64, String)], red: &[u64]) -> String {
    let holding: Vec<(u64, String)> = open
        .iter()
        .filter(|(id, _)| !red.contains(id))
        .cloned()
        .collect();
    if let Some((id, phase)) = blocking_batch(&holding) {
        return format!("behind batch #{id} ({phase})");
    }
    match red.iter().filter(|id| **id != 0).min() {
        Some(id) => {
            format!("waiting for the batch window (red batch #{id} is searched beside it)")
        }
        None => "waiting for the batch window".into(),
    }
}

/// The oldest unfinished batch that still holds its lane. A batch in its red ladder, repair or
/// split has left the line (#3022), so it is not what a queued task waits behind (decision 3278).
fn blocking_batch(open: &[(u64, String)]) -> Option<(u64, String)> {
    open.iter()
        .filter(|(_, ph)| {
            let ph = ph.to_ascii_lowercase();
            !(ph.starts_with("red") || ph.contains("repair") || ph.contains("split"))
        })
        .min_by_key(|(id, _)| *id)
        .cloned()
}

/// Record the project's queued tasks' time in landing as a `landing` wait with its reason: start
/// it for a task that has none, restate it when the reason changes, end it for a task that left
/// the queue. Record only: nothing here decides what lands.
fn record_queue_waits(d: &Arc<Daemon>, pid: ProjectId) {
    let waiting: Vec<Wait> = d
        .landing
        .lock()
        .waiting
        .get(&pid)
        .cloned()
        .unwrap_or_default();
    let mine: Vec<TaskId> = {
        let g = d.landing.lock();
        g.queue_waits
            .keys()
            .filter(|t| !waiting.iter().any(|w| w.task == **t))
            .copied()
            .collect()
    };
    // Only this project's tasks: another coordinator owns the rest.
    for t in mine {
        let own = d
            .world()
            .ok()
            .and_then(|w| w.tasks.get(&t).map(|x| x.project == pid))
            .unwrap_or(true);
        if !own {
            continue;
        }
        let Some((run, _)) = d.landing.lock().queue_waits.remove(&t) else {
            continue;
        };
        d.emit_for_run(t, run, EventKind::WaitEnded { task: t });
    }
    for w in &waiting {
        let text = queue_wait_text(d, pid, w);
        let old = d.landing.lock().queue_waits.get(&w.task).cloned();
        match old {
            Some((run, t)) if t == text && run == w.run => continue,
            Some((run, _)) => {
                d.landing.lock().queue_waits.remove(&w.task);
                d.emit_for_run(w.task, run, EventKind::WaitEnded { task: w.task });
            }
            None => {}
        }
        if d.emit_for_run(
            w.task,
            w.run,
            EventKind::WaitStarted {
                task: w.task,
                on: text.clone(),
                class: Some("landing".into()),
            },
        ) {
            d.landing.lock().queue_waits.insert(w.task, (w.run, text));
        }
    }
}

/// Reason prefix of a task failed by a refused landing configuration.
pub const CONFIG_FAILED_PREFIX: &str = "landing failed: landing is not configured";

/// MASON's own project: tasks an older build failed with a refused landing configuration go
/// back to landing once a build that reads the file is running (#2852). Once per refusal.
fn requeue_config_failed(d: &Arc<Daemon>, pid: ProjectId) {
    if crate::proposals::self_project(d).is_none_or(|(p, _)| p != pid) {
        return;
    }
    if !d.landing.lock().config_swept.insert(pid) {
        return;
    }
    let Ok(w) = d.world() else { return };
    let ids: Vec<u64> = w
        .tasks
        .values()
        .filter(|t| {
            t.project == pid
                && t.state == mason_core::State::Failed
                && t.failure
                    .as_deref()
                    .is_some_and(|f| f.starts_with(CONFIG_FAILED_PREFIX))
        })
        .map(|t| t.id.0)
        .collect();
    for id in ids {
        let ask = crate::http::RetryAsk {
            to: Some("landing".into()),
            auto: true,
            ..Default::default()
        };
        match crate::http::retry_task(d, id, ask) {
            Ok(_) => tracing::info!(
                task = id,
                "back to landing: its configuration is readable now"
            ),
            Err((code, _)) => tracing::warn!(task = id, "could not requeue for landing: {code}"),
        }
    }
}

/// Whether a task failed by a batch's "red on the base alone" verdict.
pub fn failed_on_base_alone(failure: &str) -> bool {
    failure.contains("red on the base alone")
}

/// The freeze's fix task, failed by a "red on the base alone" verdict by an earlier build, goes
/// back to landing once after each change of the base tip (#2918).
fn requeue_failed_fix(d: &Arc<Daemon>, pid: ProjectId) {
    let Some(p) = d.project(pid) else { return };
    let Some(fix) = freeze_fix_of(&d.store, &p.id) else {
        return;
    };
    let Ok(w) = d.world() else { return };
    let Some(t) = w.tasks.get(&TaskId(fix)) else {
        return;
    };
    if t.state != mason_core::State::Failed || !t.failure.as_deref().is_some_and(failed_on_base_alone)
    {
        return;
    }
    let Ok(tip) = git::rev_parse(&p.path, &p.base_ref()) else {
        return;
    };
    {
        let mut g = d.landing.lock();
        let seen = g.fix_swept.entry((pid, fix)).or_default();
        if *seen == tip {
            return;
        }
        *seen = tip;
    }
    let ask = crate::http::RetryAsk {
        to: Some("landing".into()),
        auto: true,
        ..Default::default()
    };
    match crate::http::retry_task(d, fix, ask) {
        Ok(_) => tracing::info!(task = fix, "the base-fix task is back in landing: the base moved"),
        Err((code, _)) => tracing::warn!(task = fix, "could not requeue the base-fix task: {code}"),
    }
}

/// A finished batch's integration branch is disposable, but the one-shot cleanup after the
/// batch ignores a momentary git failure (an index.lock in the worktree). Retry it on every
/// pass: delete `mason/int/<project>/b<id>` for batches whose row is finished. A running
/// batch (`finished_at` None) is never touched.
fn release_finished_integration(d: &Arc<Daemon>, pid: ProjectId) {
    let Some(p) = d.project(pid) else { return };
    let finished: Vec<String> = d
        .store
        .batches(Some(p.id.as_str()), 50)
        .unwrap_or_default()
        .into_iter()
        .filter(|b| b.finished_at.is_some())
        .map(|b| format!("mason/int/{}/b{}", p.id, b.id))
        .collect();
    if finished.is_empty() {
        return;
    }
    // Almost always every branch is long gone: one `for-each-ref` says so without the repo lock
    // (and without a `rev-parse` per finished batch under it, on every pass).
    let finished = existing_branches(&p.path, finished);
    if finished.is_empty() {
        return;
    }
    let lock = d.repo_lock(pid);
    let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
    delete_branches(&p.path, &finished);
}

/// Those of `branches` (all under one `mason/int/<project>/` prefix) that exist as local
/// branches now. A listing that fails keeps them all, so the locked pass looks as before.
fn existing_branches(repo: &Path, branches: Vec<String>) -> Vec<String> {
    let Some(prefix) = branches
        .first()
        .and_then(|b| b.rsplit_once('/'))
        .map(|(p, _)| format!("refs/heads/{p}/"))
    else {
        return branches;
    };
    if branches
        .iter()
        .any(|b| !format!("refs/heads/{b}").starts_with(&prefix))
    {
        return branches;
    }
    // A repository with a `.git` directory answers from its ref files (the loose file, else
    // `packed-refs`): no process on a pass where nothing has moved (task 3298).
    if repo.join(".git").is_dir() {
        return branches
            .into_iter()
            .filter(|b| crate::file_hold::read_ref(repo, &format!("refs/heads/{b}")).is_some())
            .collect();
    }
    match git::run(repo, &["for-each-ref", "--format=%(refname)", &prefix]) {
        Ok(out) => {
            let have: std::collections::HashSet<&str> = out.lines().collect();
            branches
                .into_iter()
                .filter(|b| have.contains(format!("refs/heads/{b}").as_str()))
                .collect()
        }
        Err(_) => branches,
    }
}

/// Delete each of `branches` that exists, detaching any worktree standing on it first. A git
/// failure is logged and the branch stays for the next pass.
fn delete_branches(repo: &Path, branches: &[String]) {
    let wts = git::worktrees(repo).unwrap_or_default();
    for branch in branches {
        let exists = git::run(
            repo,
            &[
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("refs/heads/{branch}"),
            ],
        )
        .is_ok();
        if !exists {
            continue;
        }
        for (path, b) in &wts {
            if b.as_deref() == Some(branch.as_str()) {
                if let Err(e) = git::run(path, &["checkout", "--detach", "--quiet"]) {
                    tracing::warn!("detaching {} from {branch}: {e}", path.display());
                }
            }
        }
        if let Err(e) = git::run(repo, &["branch", "-D", branch]) {
            tracing::warn!("deleting {branch}: {e}");
        }
    }
}

/// A dead daemon's batches left integration branches behind (and a worktree
/// standing on one). They are disposable: detach the worktrees and delete the
/// branches. Nothing else lives under `mason/int/<project>/`.
fn sweep_integration(d: &Arc<Daemon>, pid: ProjectId) {
    let Some(p) = d.project(pid) else { return };
    let lock = d.repo_lock(pid);
    let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
    let prefix = format!("mason/int/{}/", p.id);
    // The tree of a batch that may be reopened (#2033) stays as it is.
    let keep: Vec<String> = d
        .landing
        .offers(pid)
        .iter()
        .map(|o| format!("{prefix}b{}", o.batch))
        .collect();
    let Ok(wts) = git::worktrees(&p.path) else {
        return;
    };
    for (path, branch) in wts {
        if branch
            .as_deref()
            .is_some_and(|b| b.starts_with(&prefix) && !keep.iter().any(|k| k == b))
        {
            let _ = git::run(&path, &["checkout", "--detach", "--quiet"]);
        }
    }
    let list = git::run(
        &p.path,
        &[
            "for-each-ref",
            "--format=%(refname:short)",
            &format!("refs/heads/{prefix}"),
        ],
    )
    .unwrap_or_default();
    for b in list
        .lines()
        .filter(|b| !b.is_empty() && !keep.iter().any(|k| k == b))
    {
        let _ = git::run(&p.path, &["branch", "-D", b]);
    }
}

/// How long a configuration may stay unreadable before the owner is told.
const UNREAD_ALERT_AFTER: Duration = Duration::from_secs(300);

/// Record that the landing configuration was read (`None`) or not (`Some(why)`); an alert goes
/// up once it has stayed unread for `after`, and goes away when it is read again.
fn note_read(d: &Daemon, pid: ProjectId, unread: Option<&str>, after: Duration) {
    let key = "config-unread";
    match unread {
        None => {
            if d.landing.lock().unread_since.remove(&pid).is_some() {
                d.landing.clear(pid, key);
            }
        }
        Some(why) => {
            let since = *d
                .landing
                .lock()
                .unread_since
                .entry(pid)
                .or_insert_with(Instant::now);
            if since.elapsed() >= after {
                d.landing.raise(
                    pid,
                    key,
                    "landing-config-unread",
                    &format!(
                        "landing is held: the configuration could not be read for {} s ({why})",
                        since.elapsed().as_secs()
                    ),
                );
            }
        }
    }
}

/// The recent batch outcomes of the project, oldest first (`true` went red), read from the
/// store so a restart does not forget them (#3021).
fn recent_outcomes(d: &Daemon, pid: ProjectId) -> Vec<bool> {
    let Some(p) = d.project(pid) else {
        return vec![];
    };
    d.store
        .recent_batch_outcomes(&p.id, plan::RECENT_BATCHES as u32)
        .unwrap_or_default()
}

/// The stacking window now, "stacking window 1 of 2", when speculation is on. The window comes
/// from the stored batch history, so it survives a restart.
pub fn speculation_note(d: &Daemon, pid: ProjectId, cfg: &LandingConfig) -> Option<String> {
    if cfg.speculate == 0 || cfg.mode.uses_pr() {
        return None;
    }
    let size = d
        .landing
        .seed_speculation(pid, cfg.speculate, &recent_outcomes(d, pid));
    Some(format!("stacking window {size} of {}", cfg.speculate))
}

/// The size a batch is formed at now: the project's `max_size`, shrunk by the share of recent
/// batches that went red in their first round.
fn effective_max_size(d: &Daemon, pid: ProjectId, cfg: &LandingConfig) -> usize {
    // A testing pause (#2812) sets the size; landing.toml's value applies again when it ends.
    if cfg.mode != config::Mode::PrEach {
        if let Some(p) = crate::testing_pause::active(d, pid) {
            return p.batch_size as usize;
        }
    }
    if cfg.mode == config::Mode::PrEach {
        1
    } else {
        plan::batch_size(cfg.max_size, &recent_outcomes(d, pid))
    }
}

/// Why the batch size is what it is, when the red rate shrank it: "batch size 2 of 4: 10 of the
/// last 20 batches went red".
pub fn batch_size_note(d: &Daemon, pid: ProjectId, cfg: &LandingConfig) -> Option<String> {
    if cfg.mode == config::Mode::PrEach {
        return None;
    }
    let recent = recent_outcomes(d, pid);
    let size = plan::batch_size(cfg.max_size, &recent);
    if size >= cfg.max_size {
        return None;
    }
    let red = recent.iter().filter(|r| **r).count();
    Some(format!(
        "batch size {size} of {}: {red} of the last {} batches went red",
        cfg.max_size,
        recent.len()
    ))
}

/// The tasks `task` must not share a batch with, from conflicts that were resolved when a
/// batch was assembled (#2493), among the tasks still waiting.
fn apart_of(d: &Daemon, pid: ProjectId, task: u64) -> std::collections::BTreeSet<u64> {
    let g = d.landing.lock();
    let waiting = g.waiting.get(&pid);
    g.apart
        .get(&pid)
        .into_iter()
        .flatten()
        .filter_map(|(a, b)| match (*a == task, *b == task) {
            (true, _) => Some(*b),
            (_, true) => Some(*a),
            _ => None,
        })
        .filter(|o| waiting.is_some_and(|q| q.iter().any(|w| w.task.0 == *o)))
        .collect()
}

/// Run `f` on the project's conflict predictions, under the landing lock (so keep it short).
pub fn with_predict<R>(
    d: &Daemon,
    pid: ProjectId,
    f: impl FnOnce(&mut crate::conflictpredict::Predict) -> R,
) -> R {
    f(d.landing.lock().predict.entry(pid).or_default())
}

/// Forget the project's conflict predictions.
pub(crate) fn drop_predict(d: &Daemon, pid: ProjectId) {
    d.landing.lock().predict.remove(&pid);
}

/// The tasks a trial merge predicted `task` to conflict with (#2822), among those waiting.
fn predicted_of(d: &Daemon, pid: ProjectId, task: u64) -> std::collections::BTreeSet<u64> {
    d.landing
        .lock()
        .predict
        .get(&pid)
        .map(|p| p.apart_of(task))
        .unwrap_or_default()
}

/// Why `task` is difficult to merge (#3052), or None: a conflict with the base, a semantic
/// overlap, conflicts with two or more waiting tasks, or a change to a `[plan] hotspots` file.
fn difficult_of(
    d: &Daemon,
    pid: ProjectId,
    task: u64,
    files: &std::collections::BTreeSet<String>,
    cfg: &LandingConfig,
) -> Option<String> {
    let (base, semantic, conflicting) = {
        let g = d.landing.lock();
        match g.predict.get(&pid) {
            Some(p) => (
                p.base_conflict(task).cloned(),
                !p.semantic_base(task).is_empty()
                    || p.semantic_pairs()
                        .iter()
                        .any(|(a, b, _)| *a == task || *b == task),
                p.apart_of(task)
                    .iter()
                    .map(|o| p.base_conflict(*o).is_some())
                    .collect::<Vec<_>>(),
            ),
            None => (None, false, vec![]),
        }
    };
    plan::difficult_reason(base.as_deref(), semantic, &conflicting, files, &cfg.hotspots)
}

/// Say on each difficult waiting task why it is, and whether its conflict with the base is
/// already resolved (#3052).
fn note_difficult(d: &Daemon, pid: ProjectId, cfg: &LandingConfig, normal: &[Candidate], waiting: &[Wait]) {
    let Some(p) = d.project(pid) else { return };
    for c in normal.iter().filter(|c| c.difficult) {
        let Some(w) = waiting.iter().find(|w| w.task.0 == c.id) else {
            continue;
        };
        let Some(why) = difficult_of(d, pid, c.id, &w.footprint.files, cfg) else {
            continue;
        };
        let ahead = if mason_landing::ahead::exists(&p.path, c.id, &w.head) {
            ", resolved ahead"
        } else {
            ""
        };
        let text = format!("difficult: {why}{ahead}");
        d.progress_report(w.run, |p, now| p.set_message(&text, now));
    }
}

/// A conflict with the base that could not be resolved ahead (#3052) sends the task back to
/// development before any batch. False when the task is no longer waiting at that head (a batch
/// took it): then nothing is sent and assembly decides as before.
pub(crate) fn send_back_unresolved(d: &Arc<Daemon>, pid: ProjectId, task: u64, head: &str, files: &str) -> bool {
    let waiting = d
        .landing
        .lock()
        .waiting
        .get(&pid)
        .is_some_and(|q| q.iter().any(|w| w.task.0 == task && w.head == head));
    if !waiting {
        return false;
    }
    let files = files.trim().replace('\n', ", ");
    take(d, pid, TaskId(task));
    deliver(
        d,
        TaskId(task),
        Verdict::Conflict {
            reason: format!("conflicts with the base in {files}; resolving it ahead was refused"),
            feedback: format!(
                "Your change conflicts with the base branch in: {files}. Resolving it while the task waited to land did not produce a merge that keeps what both sides meant. Bring in the latest base branch and resolve it."
            ),
        },
    );
    true
}

/// File in a task directory: the semantic findings last recorded for the task and the head they were for.
const SEMANTIC_SENT_FILE: &str = "semantic-sent.json";

/// File in a task directory: the findings of the pre-check that were not acted on because the
/// task changes the scanner itself.
const SEMANTIC_NOTE_FILE: &str = "semantic-note.txt";

/// The semantic scanner source a task may change.
const SCANNER_SOURCE: &str = "crates/landing/src/semantic.rs";

/// Does the head's diff against the base touch the semantic scanner?
fn changes_scanner(d: &Daemon, pid: ProjectId, head: &str) -> bool {
    let Some(p) = d.project(pid) else { return false };
    mason_landing::git::run(
        &p.path,
        &["diff", "--no-renames", "--name-only", &format!("{}...{head}", p.base_ref())],
    )
    .is_ok_and(|o| o.lines().any(|l| l.trim() == SCANNER_SOURCE))
}

/// Keep the findings of a scanner-changing task as a note on the task (once per distinct set).
fn note_semantic(d: &Daemon, task: TaskId, findings: &[String]) {
    let text = format!(
        "The pre-check found the following, but this change edits the scanner itself, so the old scanner does not judge it; the batch's checks do:\n- {}",
        findings.join("\n- ")
    );
    let path = d.task_dir(task).join(SEMANTIC_NOTE_FILE);
    if std::fs::read_to_string(&path).is_ok_and(|t| t == text) {
        return;
    }
    let _ = std::fs::create_dir_all(d.task_dir(task));
    let _ = std::fs::write(&path, &text);
    let _ = d
        .store
        .set_progress_message(&[task.0], &format!("semantic pre-check findings kept as a note: {}", findings[0]));
}

/// Remember what the pre-check predicted for a task, for the owner to read.
fn record_semantic(d: &Daemon, task: TaskId, head: Option<&str>, findings: &[String]) {
    let Some(head) = head else { return };
    let v = serde_json::json!({ "head": head, "findings": findings });
    let _ = std::fs::create_dir_all(d.task_dir(task));
    let _ = std::fs::write(d.task_dir(task).join(SEMANTIC_SENT_FILE), v.to_string());
}

/// What `task`'s change breaks in the base tip that no text conflict shows (#2926).
fn semantic_base_of(d: &Daemon, pid: ProjectId, task: u64) -> Vec<String> {
    d.landing
        .lock()
        .predict
        .get(&pid)
        .map(|p| p.semantic_base(task))
        .unwrap_or_default()
}

/// Remember that a batch's assembly resolved conflicts in `resolved`: each such task stays apart
/// from the tasks merged before it in that batch (`order`), so the pair is never one batch again.
fn mark_apart(d: &Daemon, pid: ProjectId, order: &[u64], resolved: &[u64]) {
    let mut g = d.landing.lock();
    g.resolved.extend(resolved.iter().copied());
    let v = g.apart.entry(pid).or_default();
    for r in resolved {
        for e in order.iter().take_while(|t| *t != r) {
            if !v.contains(&(*e, *r)) {
                v.push((*e, *r));
            }
        }
    }
}

/// Why a queued task is kept behind an earlier one: the task, the earlier task, and the words
/// ("predicted conflict with #N", "overlaps #N", or a lane note).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueueWait {
    pub task: u64,
    pub behind: u64,
    pub text: String,
}

/// The wait reasons of the queued tasks, lane notes first and then overlaps, so for a task with
/// both the later (overlap) entry is the one a reader of the last message sees.
pub fn wait_reasons(normal: &[Candidate]) -> Vec<QueueWait> {
    let mut out: Vec<QueueWait> = plan::lane_waits(normal)
        .into_iter()
        .map(|(later, earlier, note)| QueueWait {
            task: later,
            behind: earlier,
            text: note.to_string(),
        })
        .collect();
    for (later, earlier) in plan::overlaps_of(normal) {
        // A conflict a trial merge predicted (#2822) says so.
        let predicted = normal.iter().any(|c| {
            c.id == later
                && c.predicted_apart.contains(&earlier)
                && !c.apart_from.contains(&earlier)
        });
        let untested = normal.iter().any(|c| c.id == later && c.untested);
        let risk_kind = match (
            normal.iter().find(|c| c.id == later),
            normal.iter().find(|c| c.id == earlier),
        ) {
            (Some(a), Some(b)) => plan::apart_kind(a, b)
                .filter(|k| matches!(k, plan::KeptApartKind::Iffy | plan::KeptApartKind::Alone)),
            _ => None,
        };
        let kind = if let Some(k) = risk_kind {
            k
        } else if predicted {
            plan::KeptApartKind::Predicted
        } else {
            plan::KeptApartKind::Resolved
        };
        let text = kind.phrase(earlier);
        let text = if untested || risk_kind == Some(plan::KeptApartKind::Alone) {
            "landing alone: its test step was skipped".to_string()
        } else {
            text
        };
        out.push(QueueWait {
            task: later,
            behind: earlier,
            text,
        });
    }
    out
}

/// The conflict graph of the project's waiting tasks (#2826): predictions, semantic findings,
/// conflicts resolved at assembly or ahead, and why a task is difficult. `with_ahead` also asks
/// git whether a resolved merge is kept (one `rev-parse` per task with a base conflict).
pub(crate) fn conflict_graph(
    d: &Daemon,
    pid: ProjectId,
    cfg: Option<&LandingConfig>,
    with_ahead: bool,
) -> crate::conflict_view::Graph {
    let waiting: Vec<Wait> = d.landing.lock().waiting.get(&pid).cloned().unwrap_or_default();
    let mut i = {
        let g = d.landing.lock();
        let ids: Vec<u64> = waiting.iter().map(|w| w.task.0).collect();
        let mut i = crate::conflict_view::Inputs::default();
        if let Some(p) = g.predict.get(&pid) {
            i.pairs = p.pairs().to_vec();
            i.base = p.base_conflicts().clone();
            i.sem_pairs = p.semantic_pairs().to_vec();
            i.sem_base = p.semantic_bases().clone();
        }
        i.resolved = g
            .apart
            .get(&pid)
            .into_iter()
            .flatten()
            .filter(|(a, b)| ids.contains(a) && ids.contains(b))
            .copied()
            .collect();
        i
    };
    if let (true, Some(p)) = (with_ahead, d.project(pid)) {
        for w in &waiting {
            if i.base.contains_key(&w.task.0) && mason_landing::ahead::exists(&p.path, w.task.0, &w.head) {
                let commit = git::rev_parse(&p.path, &mason_landing::batch::ahead_ref(w.task.0, &w.head))
                    .unwrap_or_default();
                i.ahead.insert(w.task.0, commit.chars().take(10).collect());
            }
        }
    }
    if let Some(cfg) = cfg {
        for w in &waiting {
            if let Some(why) = difficult_of(d, pid, w.task.0, &w.footprint.files, cfg) {
                i.difficult.insert(w.task.0, why);
            }
        }
    }
    crate::conflict_view::Graph::build(&i)
}

/// Say on each later task of an overlapping pair that it overlaps an earlier one, so a
/// duplicate is visible before it costs a round (#2493). A task with a predicted or semantic
/// conflict gets the conflict graph's words, the same the views and the CLI show (#2826).
fn note_overlaps(d: &Daemon, pid: ProjectId, normal: &[Candidate], waiting: &[Wait]) {
    let graph = conflict_graph(d, pid, None, false);
    for r in wait_reasons(normal) {
        if let Some(w) = waiting.iter().find(|w| w.task.0 == r.task) {
            let line = graph.line(r.task);
            let overlap = r.text.starts_with("overlaps") || r.text.starts_with("predicted");
            let text = if overlap && !line.is_empty() {
                format!("waits: {line}")
            } else {
                format!("waits: {}", r.text)
            };
            d.progress_report(w.run, |p, now| p.set_message(&text, now));
        }
    }
}

/// The names of the definition's suites.
fn def_suites(def: &mason_definition::Definition) -> Vec<String> {
    def.testing.suites.iter().map(|s| s.name.clone()).collect()
}

/// The landing lane of a change (#2736): the task's own new stage, decision and exit files are
/// set aside (`is_own_new` says a path is one of them); it is `Clients` when every path left
/// selects no cargo suite and at least one is a `clients/` path. A path the map leaves unmapped selects every suite, so it is `Rust`.
pub fn lane_of_paths(
    paths: &[String],
    impact: &mason_testing::ImpactMap,
    all: &[String],
    is_own_new: impl Fn(&str) -> bool,
) -> plan::Lane {
    // A change that touches no client path is never `Clients`: only client work is split off.
    if !paths.iter().any(|p| p.starts_with("clients/")) {
        return plan::Lane::Rust;
    }
    let sel: Vec<Option<Vec<String>>> = paths
        .iter()
        .filter(|p| {
            !(crate::scope::OWN_FILE_DIRS.iter().any(|d| p.starts_with(d)) && is_own_new(p))
        })
        .map(|p| match impact.select(std::slice::from_ref(p), all) {
            Selection::All => None,
            Selection::Some(v) => Some(v),
        })
        .collect();
    plan::lane_of(sel.iter().map(|o| o.as_deref()))
}

/// Names of the tests a branch adds or changes against the base: the `fn`/`func` after a test
/// attribute in the diff, or a changed hunk inside one (git names its function).
fn test_names(repo: &std::path::Path, base: &str, branch: &str) -> BTreeSet<String> {
    let range = format!("{base}...{branch}");
    let diff =
        mason_landing::git::run(repo, &["diff", "-U1", "--no-color", &range]).unwrap_or_default();
    test_names_in(&diff)
}

fn test_names_in(diff: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let mut attr = false;
    for l in diff.lines() {
        let body = l.strip_prefix(['+', '-', ' ']).unwrap_or(l).trim();
        if body.starts_with("#[test]") || body.starts_with("#[tokio::test") {
            attr = true;
            continue;
        }
        if let Some(rest) = body
            .split_once("fn ")
            .map(|(_, r)| r)
            .or_else(|| body.split_once("func ").map(|(_, r)| r))
        {
            let name: String = rest
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            let swift_test = body.contains("func test");
            if !name.is_empty() && (attr || swift_test) && !l.starts_with("@@") {
                out.insert(name);
            }
        }
        if !body.starts_with("#[") && !body.is_empty() {
            attr = false;
        }
    }
    out
}

/// Does the freeze hold this waiting task? A base-red freeze holds only the tasks whose impact
/// pick covers a suite with red tests at the tip (#3137); the others land with the known-red
/// excuse. Any other freeze, a task with no known pick, or a red the baselines do not name holds
/// every task.
fn held_by_freeze(
    d: &Daemon,
    pid: ProjectId,
    f: &mason_store::FreezeRow,
    w: &Wait,
) -> bool {
    if f.source != "base-red" || w.footprint.suites.is_empty() {
        return true;
    }
    let latest = |s: &str| d.store.latest_baseline(s).ok().flatten();
    if w.footprint.suites.iter().any(|s| {
        latest(s).is_some_and(|(_, red)| crate::base_red_once::has_failure(&red))
    }) {
        return true;
    }
    // Keep the conservative fallback only for an unexplained freeze. A raw list
    // of skipped scripts explains the apparent red without holding any task.
    !d.current_def(pid)
        .testing
        .suites
        .iter()
        .any(|s| latest(&s.name).is_some_and(|(_, entries)| !entries.is_empty()))
}

/// The batches the project's queued tasks would form if nothing changed, in landing order, by
/// the same rules [`form_and_start`] uses (`plan::form_batch` through `plan::plan_groups`).
/// Tasks marked to land now start alone at once and tasks held by a freeze wait for it: neither
/// is in a group. Reads only.
pub fn planned_groups(d: &Daemon, pid: ProjectId) -> Vec<plan::PlannedGroup> {
    let Some((normal, cfg)) = planned_candidates(d, pid) else {
        return vec![];
    };
    let moving = moving_tasks(d, pid);
    let others = if d.cfg.landing_window_always {
        moving.len().max(1)
    } else {
        moving.len()
    };
    plan::plan_groups_d(
        &normal,
        landing_clock(d),
        cfg.window,
        effective_max_size(d, pid, &cfg),
        others,
        cfg.difficult_max,
    )
}

/// The kind of each planned group, for the landing time forecast (#3174): express when a task's
/// tests are skipped, else solo or stacked by its size.
pub fn group_kinds(
    d: &Daemon,
    pid: ProjectId,
    groups: &[plan::PlannedGroup],
) -> Vec<mason_core::landing_eta::BatchKind> {
    groups
        .iter()
        .map(|g| {
            let untested = g
                .tasks
                .iter()
                .any(|t| untested_debt(d, pid, TaskId(*t)).is_some());
            mason_core::landing_eta::BatchKind::planned(g.tasks.len(), untested)
        })
        .collect()
}

/// A queued task a running batch keeps out: a trial merge predicted a conflict with one of its
/// tasks (#2958).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunKept {
    pub task: u64,
    pub from_task: u64,
    pub from_batch: u64,
    pub kind: plan::KeptApartKind,
}

/// What the views draw of the plan besides the groups themselves (#2958).
#[derive(Clone, Debug, Default)]
pub struct PlanExtras {
    /// Queued tasks' ranks (priority, then age): the priority is `rank / 1e9`.
    pub ranks: std::collections::BTreeMap<u64, u64>,
    /// Tasks of the groups flagged land-now.
    pub land_now: BTreeSet<u64>,
    /// Queued tasks kept out by a running batch.
    pub from_running: Vec<RunKept>,
    /// What keeps the first group from starting beside the running batches, and the cap.
    pub first_blocker: Option<plan::Blocker>,
    pub parallel: usize,
}

/// The priority a rank stands for ("urgent" | "high" | "normal" | "low").
pub fn priority_of_rank(rank: u64) -> &'static str {
    match rank / 1_000_000_000 {
        0 => "urgent",
        1 => "high",
        2 => "normal",
        _ => "low",
    }
}

/// The project's running batches: row id and footprint.
pub fn running_footprints(d: &Daemon, pid: ProjectId) -> Vec<(u64, Footprint)> {
    d.landing
        .lock()
        .running
        .get(&pid)
        .map(|v| {
            v.iter()
                .map(|r| {
                    (
                        r.link.batch.load(std::sync::atomic::Ordering::SeqCst),
                        r.footprint.clone(),
                    )
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Rank, land-now marks, what running batches keep out and what blocks the first group (read
/// only). `groups` is [`planned_groups`].
pub fn plan_extras(d: &Daemon, pid: ProjectId, groups: &[plan::PlannedGroup]) -> PlanExtras {
    let Some((normal, cfg)) = planned_candidates(d, pid) else {
        return PlanExtras::default();
    };
    let running = running_footprints(d, pid);
    let mut out = PlanExtras {
        ranks: normal.iter().map(|c| (c.id, c.rank)).collect(),
        parallel: cfg.parallel,
        ..Default::default()
    };
    let waiting: Vec<Wait> = d
        .landing
        .lock()
        .waiting
        .get(&pid)
        .cloned()
        .unwrap_or_default();
    for w in &waiting {
        if matches!(
            flag_of(d, w).as_deref(),
            Some("now" | crate::suites::LAND_NOW_RUNNING)
        ) {
            out.land_now.insert(w.task.0);
        }
    }
    // Every open batch of the project (one in its post-land tier too) keeps out the tasks a
    // trial merge predicted to conflict with its members.
    let pname = d.project(pid).map(|p| p.id.clone()).unwrap_or_default();
    let open: Vec<mason_store::BatchRow> = d
        .store
        .batches(Some(&pname), 50)
        .unwrap_or_default()
        .into_iter()
        .filter(|b| b.finished_at.is_none())
        .collect();
    for b in &open {
        let batch = &b.id;
        let ids = |s: &str| -> Vec<u64> { s.split(',').filter_map(|x| x.parse().ok()).collect() };
        let done: Vec<u64> = ids(&b.landed).into_iter().chain(ids(&b.parked)).collect();
        let members: Vec<u64> = ids(&b.tasks)
            .into_iter()
            .filter(|t| !done.contains(t))
            .collect();
        for c in &normal {
            if let Some(m) = members.iter().find(|m| c.predicted_apart.contains(m)) {
                out.from_running.push(RunKept {
                    task: c.id,
                    from_task: *m,
                    from_batch: *batch,
                    kind: plan::KeptApartKind::Predicted,
                });
            }
        }
    }
    if let Some(first) = groups.first() {
        let fp = first
            .tasks
            .iter()
            .filter_map(|t| waiting.iter().find(|w| w.task.0 == *t))
            .map(|w| w.footprint.clone())
            .reduce(|a, b| a.union(&b))
            .unwrap_or_default();
        out.first_blocker = plan::alongside_blocker(&running, &fp, cfg.parallel);
    }
    out
}

/// Why each queued task is kept behind another, read-only (the views show it on the card).
pub fn queue_waits(d: &Daemon, pid: ProjectId) -> Vec<QueueWait> {
    planned_candidates(d, pid)
        .map(|(normal, _)| wait_reasons(&normal))
        .unwrap_or_default()
}

/// The ids of the tasks that fix a red on the base and have not ended.
fn red_fix_ids(d: &Daemon) -> BTreeSet<u64> {
    d.world().map_or_else(
        |_| BTreeSet::new(),
        |w| {
            w.tasks
                .values()
                .filter(|t| !t.state.is_terminal() && crate::redfix::is_red_fix(t))
                .map(|t| t.id.0)
                .collect()
        },
    )
}

/// Is the project's landing in its red lane: a red fix waits, or a batch of red fixes runs?
fn in_red_lane(red_fix_waiting: bool, red_batch_running: bool) -> bool {
    red_fix_waiting || red_batch_running
}

/// Does a task that is no land-now or force mark wait for the red fix? Every task but a red fix
/// does while the lane is on; `form_and_start` and the plan view both ask this.
fn waits_for_red_fix(red_lane: bool, task_is_red_fix: bool) -> bool {
    red_lane && !task_is_red_fix
}

/// May a task that would wait for the red fix form a batch beside it (#3803)? Only a
/// client-only one, when every fix holding the lane (`fixes`) is a Rust one with known files that
/// shares no file with it, and no suite but `guards`, and none of its own suites is in
/// `base_red`. Its batch then cannot block the fix (`plan::alongside_blocker`).
fn passes_red_fixes(task: &Footprint, fixes: &[Footprint], base_red: &BTreeSet<String>) -> bool {
    task.lane == plan::Lane::Clients
        && !fixes.is_empty()
        && task.suites.is_disjoint(base_red)
        && fixes.iter().all(|f| {
            f.lane == plan::Lane::Rust
                && !f.files.is_empty()
                && f.files.is_disjoint(&task.files)
                && f.suites.intersection(&task.suites).all(|s| s == "guards")
        })
}

/// Is the red lane on, and which waiting tasks does it hold: every task but a red fix and those
/// [`passes_red_fixes`] lets by. `form_and_start` and the plan view both ask this.
fn red_lane_holds(
    d: &Daemon,
    pid: ProjectId,
    waiting: &[Wait],
    red_tasks: &BTreeSet<u64>,
    freeze: Option<&mason_store::FreezeRow>,
) -> (bool, BTreeSet<u64>) {
    let live = live_red_fixes(d, pid, waiting, red_tasks, freeze);
    let batch_running = red_batch_running(d, pid);
    let red_lane = in_red_lane(!live.is_empty(), batch_running);
    if !red_lane {
        return (false, BTreeSet::new());
    }
    let mut fixes: Vec<Footprint> = live;
    if batch_running {
        let g = d.landing.lock();
        fixes.extend(
            g.running
                .get(&pid)
                .into_iter()
                .flatten()
                .filter(|r| r.red)
                .map(|r| r.footprint.clone()),
        );
    }
    let base_red: BTreeSet<String> = waiting
        .iter()
        .filter(|w| w.footprint.lane == plan::Lane::Clients)
        .flat_map(|w| w.footprint.suites.iter())
        .filter(|s| red_at_base(d, s))
        .cloned()
        .collect();
    let held = waiting
        .iter()
        .filter(|w| {
            waits_for_red_fix(red_lane, red_tasks.contains(&w.task.0))
                && !passes_red_fixes(&w.footprint, &fixes, &base_red)
        })
        .map(|w| w.task.0)
        .collect();
    (red_lane, held)
}

/// Does the latest baseline of `suite` name a test that ran and failed?
fn red_at_base(d: &Daemon, suite: &str) -> bool {
    d.store
        .latest_baseline(suite)
        .ok()
        .flatten()
        .is_some_and(|(_, red)| crate::base_red_once::has_failure(&red))
}

/// The footprints of the red fixes waiting that can land now, so the rest of the queue waits for
/// them. Only a fix the red pause counts as live (it fails nothing, asks the owner nothing, waits for no approval),
/// that a freeze does not hold back, and while the pause is inside `red_pause_max_s` (0 turns
/// the lane off with the pause). A red fix that cannot move never holds the queue.
fn live_red_fixes(
    d: &Daemon,
    pid: ProjectId,
    waiting: &[Wait],
    red_tasks: &BTreeSet<u64>,
    freeze: Option<&mason_store::FreezeRow>,
) -> Vec<Footprint> {
    let Ok(w) = d.world() else { return vec![] };
    let cap = d.project(pid).map_or(0, |p| p.red_pause_max_s);
    waiting
        .iter()
        .filter(|x| red_tasks.contains(&x.task.0))
        .filter(|x| {
            crate::redlane::fix_holds_landing(&w, pid, cap, now_ms(), &[x.task], &|t| {
                freeze.is_some_and(|f| f.fix_task != Some(t.0) && held_by_freeze(d, pid, f, x))
            })
        })
        .map(|x| x.footprint.clone())
        .collect()
}

/// Does a running batch of `pid` consist of red fixes? Always no when the project turned the
/// red pause off (`red_pause_max_s = 0`): the lane and the pause are one switch.
fn red_batch_running(d: &Daemon, pid: ProjectId) -> bool {
    if d.project(pid).is_none_or(|p| p.red_pause_max_s == 0) {
        return false;
    }
    d.landing
        .lock()
        .running
        .get(&pid)
        .is_some_and(|v| v.iter().any(|r| r.red))
}

/// The queued tasks that would form batches (not land-now, not frozen out), and the config.
fn planned_candidates(d: &Daemon, pid: ProjectId) -> Option<(Vec<Candidate>, LandingConfig)> {
    let waiting: Vec<Wait> = d
        .landing
        .lock()
        .waiting
        .get(&pid)
        .cloned()
        .unwrap_or_default();
    if waiting.is_empty() {
        return None;
    }
    let cfg = read_config(d, pid).ok()?;
    let pname = d.project(pid).map(|p| p.id.clone()).unwrap_or_default();
    let freeze = d
        .store
        .freezes()
        .ok()
        .and_then(|v| v.into_iter().find(|f| f.project == pname));
    let mut normal: Vec<Candidate> = vec![];
    let red_tasks = red_fix_ids(d);
    // What `form_and_start` does: while a red fix waits or a batch of them runs, the plan leaves
    // out the tasks that wait for it.
    let (_, held) = red_lane_holds(d, pid, &waiting, &red_tasks, freeze.as_ref());
    for w in &waiting {
        let flag = flag_of(d, w);
        let alone = match flag.as_deref() {
            Some("force") => true,
            Some("now" | crate::suites::LAND_NOW_RUNNING) => {
                freeze.as_ref().is_none_or(|f| f.fix_task == Some(w.task.0))
            }
            _ => false,
        };
        if alone
            || held.contains(&w.task.0)
            || freeze
                .as_ref()
                .is_some_and(|f| f.fix_task != Some(w.task.0) && held_by_freeze(d, pid, f, w))
        {
            continue;
        }
        // Read before the literal: its guard would live to the end of the statement, and
        // `difficult_of` takes the same lock.
        let passed_over = d.landing.lock().passed_over.get(&w.task.0).copied().unwrap_or(0);
        normal.push(Candidate {
            id: w.task.0,
            rank: w.rank,
            ready_at: w.ready_at,
            footprint: w.footprint.clone(),
            apart_from: apart_of(d, pid, w.task.0),
            predicted_apart: predicted_of(d, pid, w.task.0),
            lane: w.footprint.lane,
            untested: untested_debt(d, pid, w.task).is_some(),
            passed_over,
            difficult: difficult_of(d, pid, w.task.0, &w.footprint.files, &cfg).is_some(),
            risk: risk_of(d, pid, w.task, &w.footprint.files),
            red: red_tasks.contains(&w.task.0),
        });
    }
    Some((normal, cfg))
}

/// The owner closes the batch window: the first planned group, which waits on the window, forms
/// at once on the next look and goes through normal landing. Nothing is flagged and no debt is
/// recorded. Refuses (with why) when no planned group waits on the window. Returns its tasks.
pub fn close_window(d: &Arc<Daemon>, pid: ProjectId, who: &str) -> Result<Vec<u64>, String> {
    let groups = planned_groups(d, pid);
    let first = groups
        .first()
        .filter(|g| matches!(g.end, plan::GroupEnd::Window(_)))
        .ok_or_else(|| "no planned group is waiting on the batch window".to_string())?;
    let tasks = first.tasks.clone();
    d.landing.lock().close_window.insert(pid, now_ms());
    tracing::info!(project = pid.0, tasks = ?tasks, "window closed by {who}");
    d.landing.wake();
    d.poke();
    Ok(tasks)
}

/// One look at the queue: start whatever may start. Returns how many tasks
/// wait and how long until the next batch is due.
/// What an xcodebuild or similar build says when it fails without a test or a compile error.
pub(crate) const ENV_BUILD_MARKS: [&str; 2] = ["TEST BUILD FAILED", "BUILD FAILED"];

/// Is this red a build failure of the machine's rather than the change's: a failed build that
/// names no failing test and shows no compile error? A compile error in a file the batch
/// changed is a task's, so any `error:` line keeps the red a real one.
/// How many times a batch may wait on a build failure that names no test, over one base,
/// before the failure is bisected like any other red.
const ENV_WAIT_CAP: u32 = 3;

/// Counts one more environment wait for `project` over `base` and returns the count so far.
fn env_wait_count(project: &str, base: &str) -> u32 {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};
    static WAITS: OnceLock<Mutex<HashMap<String, u32>>> = OnceLock::new();
    let mut m = WAITS
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    // Keep only this project's current base: an older base's count no longer matters.
    m.retain(|k, _| !k.starts_with(&format!("{project}@")) || k == &format!("{project}@{base}"));
    let n = m.entry(format!("{project}@{base}")).or_insert(0);
    *n += 1;
    *n
}

pub(crate) fn env_build_red(r: &crate::suites::OverRun) -> bool {
    if r.green || r.failed.is_empty() || !r.failing.is_empty() || !r.unfinished.is_empty() {
        return false;
    }
    if !r
        .notes
        .iter()
        .any(|n| ENV_BUILD_MARKS.iter().any(|m| n.contains(m)))
    {
        return false;
    }
    !r.notes.iter().any(|n| {
        n.lines().any(|l| {
            let l = l.trim();
            l.contains("error:") || l.starts_with("error[") || l.contains("fatal error")
        })
    })
}

/// Where to read the failed CI jobs: each job's page address and its run and job numbers, as
/// ` Jobs: pr-gate/Desktop: <address> (run N, job M)`; empty when no job has a page (task 2510).
/// A task filed from a batch-red reason then carries what `fetch_ci` needs.
pub fn red_links(repo: Option<&str>, pages: &[crate::cifiles::RedJob]) -> String {
    if pages.is_empty() {
        return String::new();
    }
    let each: Vec<String> = pages
        .iter()
        .map(|j| match repo {
            Some(r) => format!(
                "{}: https://github.com/{r}/actions/runs/{}/job/{} (run {}, job {})",
                j.label, j.run, j.job, j.run, j.job
            ),
            None => format!("{}: run {}, job {}", j.label, j.run, j.job),
        })
        .collect();
    format!(" CI jobs: {}.", each.join("; "))
}

/// What a check of the base alone says about a red: `Some(true)` red there too, `Some(false)`
/// green, `None` no answer. A CI run that gave no answer (cancelled, timed out, runner lost) is
/// not green and not the same red: it is `None`, never "the base shows the same failure".
pub fn base_reading(green: bool, ci_gave_no_answer: bool) -> Option<bool> {
    if green {
        Some(false)
    } else if ci_gave_no_answer {
        None
    } else {
        Some(true)
    }
}

/// The reason a batch waits on a build failure that names no test (task 2510). `at_base` is
/// [`base_reading`]; `links` is [`red_links`].
pub fn env_build_reason(
    batch_id: u64,
    failed: &[String],
    at_base: Option<bool>,
    links: &str,
) -> String {
    format!(
        "batch #{batch_id} is red in {} with a build failure that names no test ({}), twice; {} nobody is blamed and the batch waits.{links}",
        failed.join(", "),
        ENV_BUILD_MARKS.join(" / "),
        if at_base.is_some() {
            "the base shows the same failure,"
        } else {
            "the base could not be checked,"
        }
    )
}

/// Batch-note markers (#1673): a landing that went alone under `verify = "after"`, and a red
/// post-land run recorded on the batch it was run for. `mason report` counts both.
pub const LANDED_ALONE: &str = "landed alone, verified after landing";
pub const POST_LAND_RED: &str = "post-land red";
/// The note of a post-land revert's batch (#3027); a landing whose note has it is never reverted.
pub const POST_LAND_REVERT: &str = "revert of";
/// The note of a verified batch whose owed exit scripts run after it (#3553).
pub const EXIT_OWED: &str = "exit scripts owed to the post-land run";

/// Files whose change on the base means a task tested before it cannot be trusted without a
/// full run, whatever else it touches: they change what everything builds against.
fn shifts_everything(f: &str) -> bool {
    let name = f.rsplit('/').next().unwrap_or(f);
    matches!(
        name,
        "Cargo.toml" | "Cargo.lock" | "build.rs" | "rust-toolchain.toml"
    )
}

/// Whether a change to `files` touches the landing code itself (#3025).
pub fn touches_landing(files: &std::collections::BTreeSet<String>) -> bool {
    files.iter().any(|f| {
        f.starts_with("crates/landing/")
            || f == "crates/daemon/src/landing.rs"
            || f.starts_with("crates/daemon/src/suites")
    })
}

/// Whether a batch parked the task at the head it waits with now (#3135). A park at an older head
/// says nothing about the new one. A batch that kept no heads (stacked, forced, old) counts, as
/// does a task whose current head is unknown.
fn parked_at_head(d: &Daemon, batch: u64, task: u64, now_head: Option<&str>) -> bool {
    let Some(now) = now_head else { return true };
    let heads = d
        .store
        .batch_resume(batch)
        .ok()
        .flatten()
        .and_then(|r| crate::reopen::parse_heads(&r.heads));
    match heads.and_then(|h| h.into_iter().find(|(t, _)| *t == task)) {
        Some((_, h)) => h == now,
        None => true,
    }
}

/// The task's risk class (#3025): never when its test step was skipped (#3011's check; this is
/// the batch path, where a skipped task still goes alone: under `verify = "after"` it lands
/// alone before it gets here, #3373), iffy when
/// a batch sent it back before, a resolver resolved its conflict, or it changes the landing code.
pub fn risk_of(
    d: &Daemon,
    pid: ProjectId,
    task: TaskId,
    files: &std::collections::BTreeSet<String>,
) -> plan::Risk {
    if untested_debt(d, pid, task).is_some() {
        return plan::Risk::Never;
    }
    let id = task.0.to_string();
    let now_head = submitted_head(d, task);
    let sent_back = d
        .project(pid)
        .and_then(|p| d.store.batches(Some(&p.id), 200).ok())
        .is_some_and(|rows| {
            rows.iter().any(|b| {
                b.parked.split(',').any(|t| t == id)
                    && parked_at_head(d, b.id, task.0, now_head.as_deref())
            })
        });
    if sent_back || d.landing.lock().resolved.contains(&task.0) || touches_landing(files) {
        plan::Risk::Iffy
    } else {
        plan::Risk::Maybe
    }
}

/// The open debt that skips the task's own test step, if it has one: such a task has not been
/// tested, so it lands in a batch of its own (#3011).
fn untested_debt(d: &Daemon, pid: ProjectId, task: TaskId) -> Option<u64> {
    let def = d.current_def(pid);
    let step = def
        .steps
        .iter()
        .find(|s| s.kind == mason_definition::StepType::Test)?;
    let Some(id) = crate::suites::skip_for(d, task, "", &step.name) else {
        // A test step that ran only the direct tests and owes the rest as a `tests:list` debt
        // is untested too: it batches with the others of its kind (#3139).
        return d.store.open_debt_snapshot().ok().and_then(|all| {
            all.scopes
                .iter()
                .find(|x| x.1 == task.0 && x.2.starts_with(crate::impact_brake::LIST_SCOPE))
                .map(|x| x.0)
        });
    };
    // A landing-only testing pause skips tests in landing, but the task's own test step ran or
    // will run: it is not untested (#3130).
    let landing_only = d
        .store
        .open_debt_snapshot()
        .ok()
        .and_then(|s| s.reasons.get(&id).map(|r| crate::testing_pause::landing_only_reason(r)))
        .unwrap_or(false);
    (!landing_only).then_some(id)
}

/// The open debt that skips the task's whole test step (`step:test` or `tests:all`), if it has
/// one and it is not a landing-only pause. Such a task has no test result to go stale, so it may
/// land alone (#3373). A task that ran its direct tests and owes the rest (`tests:list`) is not
/// one.
fn owner_skip_debt(d: &Daemon, pid: ProjectId, task: TaskId) -> Option<u64> {
    let def = d.current_def(pid);
    let step = def
        .steps
        .iter()
        .find(|s| s.kind == mason_definition::StepType::Test)?;
    let id = crate::suites::skip_for(d, task, "", &step.name)?;
    let landing_only = d
        .store
        .open_debt_snapshot()
        .ok()
        .and_then(|s| s.reasons.get(&id).map(|r| crate::testing_pause::landing_only_reason(r)))
        .unwrap_or(false);
    (!landing_only).then_some(id)
}

/// Whether the "not landed alone" line for this task and head is new: true once per pair, so a
/// task that waits does not log it every tick (#3130).
pub fn not_alone_first(d: &Daemon, task: u64, head: &str) -> bool {
    d.landing
        .lock()
        .not_alone_said
        .insert((task, head.to_string()))
}

/// May this task land alone, with only the cheap tiers, under `verify = "after"`? `Ok` when its
/// head sits on the base's current tip, or the base moved only in files the task does not touch
/// (and none that shifts every build), or its test step was skipped (nothing to go stale). `Err` says why not, and the task goes through the batch
/// path as it would under `verify = "before"`.
fn qualifies_alone(
    d: &Daemon,
    pid: ProjectId,
    cfg: &LandingConfig,
    w: &Wait,
    pass_tip: &mut Option<Result<String, String>>,
) -> Result<(), String> {
    if cfg.verify != config::Verify::After {
        return Err("verify is \"before\"".into());
    }
    // A task whose whole test step was skipped has no test result to go stale: it lands alone
    // whatever the base moved in, and its post-land run owes and pays the skipped suites (#3373).
    // One that ran only its direct tests and owes the rest still counts as untested here.
    let skipped = owner_skip_debt(d, pid, w.task).is_some();
    if !skipped {
        if let Some(debt) = untested_debt(d, pid, w.task) {
            return Err(format!("its test step was skipped (debt #{debt})"));
        }
    }
    if cfg.mode != config::Mode::Direct {
        return Err("only the direct mode lands alone".into());
    }
    if let Some(h) = d.landing.post_land_hold(pid) {
        return Err(format!(
            "the base is held after a red post-land run: {}",
            h.reason
        ));
    }
    let p = d.project(pid).ok_or("no such project")?;
    // The fetch (when due) and the read of the base tip happen once per pass, for the first task
    // that gets this far; the later tasks of the pass reuse the result, a failed fetch included.
    let tip = pass_tip
        .get_or_insert_with(|| {
            // One fetch serves every queued task of a pass, and the passes after it until the base
            // is `IN_BASE_FETCH_EVERY` old: a fetch per task per pass hit the remote about once a
            // second. A base up to that old only picks the lane: the solo batch fetches again when
            // it assembles and before its push, folds in what moved, and the push is a
            // fast-forward the remote refuses otherwise. A failed fetch is returned and does not
            // count as fresh.
            let last = d.landing.lock().in_base_fetched.get(&pid).copied();
            if fetch_due(last, Instant::now(), IN_BASE_FETCH_EVERY) {
                d.fetch_remote(pid)?;
                d.landing.lock().in_base_fetched.insert(pid, Instant::now());
            }
            let base_ref = match &p.remote {
                Some(r) => format!("{r}/{}", p.base),
                None => p.base.clone(),
            };
            git::rev_parse(&p.path, &base_ref).map_err(|e| e.to_string())
        })
        .clone()?;
    // What git says about this head at this tip does not change until the tip does; the checks
    // that depend on anything else run on it every call. A failed git call is not kept.
    let mut known = d
        .landing
        .lock()
        .solo_git_memo
        .entry(pid)
        .or_default()
        .get(&tip, &w.head);
    let before = known.clone();
    let mut git_said = match known.take() {
        Some(k) => k,
        None => SoloGit {
            mb: git::run(&p.path, &["merge-base", &w.head, &tip])
                .map_err(|e| e.to_string())?
                .trim()
                .to_string(),
            moved: None,
        },
    };
    if git_said.mb == tip || skipped {
        if before.is_none() {
            d.landing
                .lock()
                .solo_git_memo
                .entry(pid)
                .or_default()
                .put(&tip, &w.head, git_said);
        }
        return Ok(());
    }
    // The base moved since the task was tested.
    let mb = git_said.mb.clone();
    let moved = match git_said.moved.clone() {
        Some(m) => m,
        None => {
            let m = git::run(&p.path, &["diff", "--name-only", &format!("{mb}..{tip}")])
                .map_err(|e| e.to_string());
            if let Ok(m) = &m {
                git_said.moved = Some(m.clone());
            }
            d.landing
                .lock()
                .solo_git_memo
                .entry(pid)
                .or_default()
                .put(&tip, &w.head, git_said);
            m?
        }
    };
    for f in moved.lines() {
        if w.footprint.files.contains(f) {
            return Err(format!("the base moved in {f}, which the task changes"));
        }
        if shifts_everything(f) {
            return Err(format!("the base moved in {f}"));
        }
    }
    Ok(())
}

/// How long the fetched base is trusted by the in-base look before it is fetched again.
///
/// The 60 s is enough: MASON's own landings move the remote-tracking base when they push, and the
/// outside-push watcher fetches on its own cadence for a merge made by hand.
const IN_BASE_FETCH_EVERY: Duration = Duration::from_secs(60);

/// Whether the base is due a fetch: never fetched, or the last fetch is `every` old or older.
/// The in-base look and the land-alone check read the same clock through this.
fn fetch_due(last: Option<Instant>, now: Instant, every: Duration) -> bool {
    last.is_none_or(|t| now.saturating_duration_since(t) >= every)
}

/// The (task, head) pairs found not to be on the base at one tip. A pass at the same tip skips
/// them; a new tip empties the set.
#[derive(Default)]
struct InBaseMemo {
    tip: String,
    not_in: HashSet<(u64, String)>,
}

impl InBaseMemo {
    /// Whether this pair is known not to be on `tip`. A different tip forgets everything first.
    fn known_not_in(&mut self, tip: &str, task: u64, head: &str) -> bool {
        if self.tip != tip {
            self.tip = tip.to_string();
            self.not_in.clear();
        }
        self.not_in.contains(&(task, head.to_string()))
    }

    /// Note that this pair is not on `tip`. An answer for a tip other than the one held (another
    /// pass moved it meanwhile) is dropped rather than filed under the wrong tip.
    fn note_not_in(&mut self, tip: &str, task: u64, head: &str) {
        if self.tip == tip {
            self.not_in.insert((task, head.to_string()));
        }
    }

    /// Drop pairs no longer queued, so the set does not outgrow the queue.
    fn keep_only(&mut self, waiting: &[Wait]) {
        self.not_in
            .retain(|(t, h)| waiting.iter().any(|w| w.task.0 == *t && &w.head == h));
    }
}

/// What git said about one head against one base tip for the land-alone check: the merge base,
/// and the files the base moved since it (`None` until asked, since it is not always needed).
#[derive(Clone)]
struct SoloGit {
    mb: String,
    moved: Option<String>,
}

/// The `SoloGit` answers for the queued heads at one base tip. A new tip empties it.
#[derive(Default)]
struct SoloGitMemo {
    tip: String,
    heads: HashMap<String, SoloGit>,
}

impl SoloGitMemo {
    /// The answer held for this head at `tip`. A different tip forgets everything first.
    fn get(&mut self, tip: &str, head: &str) -> Option<SoloGit> {
        if self.tip != tip {
            self.tip = tip.to_string();
            self.heads.clear();
        }
        self.heads.get(head).cloned()
    }

    /// Keep an answer for `tip`; one for a tip other than the one held is dropped.
    fn put(&mut self, tip: &str, head: &str, v: SoloGit) {
        if self.tip == tip {
            self.heads.insert(head.to_string(), v);
        }
    }

    /// Drop heads no longer queued, so the map does not outgrow the queue.
    fn keep_only(&mut self, waiting: &[Wait]) {
        self.heads
            .retain(|h, _| waiting.iter().any(|w| &w.head == h));
    }
}

/// Queued tasks (not in a batch: members of a forming or running batch are left to it) whose
/// recorded head is already an ancestor of the base tip are marked landed with no batch, whether
/// landing is paused or not. Their open debts stay as they are (#3176). Returns how many.
pub fn mark_queued_in_base(d: &Arc<Daemon>, pid: ProjectId, fetch_now: bool) -> usize {
    let waiting: Vec<Wait> = d
        .landing
        .lock()
        .waiting
        .get(&pid)
        .cloned()
        .unwrap_or_default();
    if waiting.is_empty() {
        return 0;
    }
    let Some(p) = d.project(pid) else { return 0 };
    let last = d.landing.lock().in_base_fetched.get(&pid).copied();
    let due = fetch_now || fetch_due(last, Instant::now(), IN_BASE_FETCH_EVERY);
    if due {
        d.landing.lock().in_base_fetched.insert(pid, Instant::now());
        let _ = d.fetch_remote(pid);
    }
    let base_ref = match &p.remote {
        Some(r) => format!("{r}/{}", p.base),
        None => p.base.clone(),
    };
    let Ok(tip) = git::rev_parse(&p.path, &base_ref) else {
        return 0;
    };
    d.landing
        .lock()
        .in_base_memo
        .entry(pid)
        .or_default()
        .keep_only(&waiting);
    d.landing
        .lock()
        .solo_git_memo
        .entry(pid)
        .or_default()
        .keep_only(&waiting);
    let mut n = 0;
    // The members of a dead daemon's batch that may be reopened are left to it: it waits for them
    // to rejoin the queue, and a member marked landed here would never rejoin (it would be
    // dropped after its grace, and its mates re-formed without it).
    let offered: Vec<u64> = d
        .landing
        .offers(pid)
        .iter()
        .flat_map(|o| o.tasks.iter().map(|(t, _)| *t))
        .collect();
    for w in &waiting {
        if offered.contains(&w.task.0) {
            continue;
        }
        let known = d
            .landing
            .lock()
            .in_base_memo
            .entry(pid)
            .or_default()
            .known_not_in(&tip, w.task.0, &w.head);
        if known {
            continue;
        }
        if !git::is_ancestor(&p.path, &w.head, &tip) {
            d.landing
                .lock()
                .in_base_memo
                .entry(pid)
                .or_default()
                .note_not_in(&tip, w.task.0, &w.head);
            continue;
        }
        // Still queued (a batch may have taken it since the list was read)?
        let still = d
            .landing
            .lock()
            .waiting
            .get(&pid)
            .is_some_and(|q| q.iter().any(|x| x.task == w.task && x.head == w.head));
        if !still {
            continue;
        }
        take(d, pid, w.task);
        let short: String = tip.chars().take(10).collect();
        d.progress_message(
            w.run,
            &format!("already on {} at {short}: marked landed", p.base),
        );
        deliver(d, w.task, Verdict::Landed);
        // A batch a restart abandoned while it was promoting did land this task: say so there.
        let _ = d.store.credit_abandoned_batch(&p.id, w.task.0);
        n += 1;
    }
    if n > 0 {
        *d.landing.lock().in_base_marked.entry(pid).or_default() += n as u64;
    }
    n
}

impl Landing {
    /// Queued tasks marked landed because they were already on the base, since the daemon started.
    pub fn in_base_marked(&self, p: ProjectId) -> u64 {
        self.lock().in_base_marked.get(&p).copied().unwrap_or(0)
    }
}

fn form_and_start(
    d: &Arc<Daemon>,
    pid: ProjectId,
    last: &mut Instant,
) -> (usize, Option<Duration>) {
    mark_queued_in_base(d, pid, false);
    let waiting: Vec<Wait> = d
        .landing
        .lock()
        .waiting
        .get(&pid)
        .cloned()
        .unwrap_or_default();
    let elapsed = last.elapsed();
    *last = Instant::now();
    {
        let mut g = d.landing.lock();
        let running = g.running.get(&pid).is_some_and(|v| !v.is_empty());
        g.note_idle(pid, !waiting.is_empty(), running, elapsed);
    }
    let queued: Vec<(u64, String)> = waiting.iter().map(|w| (w.task.0, w.head.clone())).collect();
    for o in d.landing.offers(pid) {
        if let crate::reopen::Decision::Drop(why) = crate::reopen::decide(&o, &queued, now_ms()) {
            crate::reopen::give_up(d, &o, &why);
            d.landing.remove_offer(pid, o.batch);
        }
    }
    if waiting.is_empty() {
        return (0, None);
    }
    if d.landing.draining() {
        // A self-update is waiting for the running batches and checks: nothing new starts,
        // unless a batch is expected to end before the drain would (#1601). The queue is left
        // as it is. `set_draining(false)` wakes this again. A deliberate hold is not idleness.
        let typical = d
            .project(pid)
            .and_then(|p| crate::drainfill::typical_batch(d, &p.id));
        if !d.landing.drain_admits(pid, typical) {
            d.landing.lock().idle_ms.remove(&pid);
            return (waiting.len(), Some(Duration::from_secs(1)));
        }
    }
    if let Some(wait) = network_held(d, pid) {
        // A deliberate hold is not idleness.
        d.landing.lock().idle_ms.remove(&pid);
        return (waiting.len(), Some(wait));
    }
    if let Some(wait) = environment_held(d, pid) {
        d.landing.lock().idle_ms.remove(&pid);
        return (waiting.len(), Some(wait));
    }
    let cfg = match read_config(d, pid) {
        Ok(c) => {
            note_read(d, pid, None, UNREAD_ALERT_AFTER);
            d.landing.clear(pid, "config-refused");
            d.landing.lock().last_good_config.insert(pid, c.clone());
            requeue_config_failed(d, pid);
            requeue_failed_fix(d, pid);
            c
        }
        Err(ConfigError::Unread(e)) => {
            // Git failed: nobody knows what the configuration says, so nothing starts and
            // nothing is failed. The queue stays as it is; look again shortly.
            note_read(d, pid, Some(&e), UNREAD_ALERT_AFTER);
            // Held and alerted on its own: not idleness.
            d.landing.lock().idle_ms.remove(&pid);
            return (waiting.len(), Some(Duration::from_secs(2)));
        }
        Err(ConfigError::Refused(e)) => {
            // The base's file says something this build does not accept (a key or a value only
            // a newer build reads, or a mistake). No task is failed for it (decision 3127): the
            // last configuration this daemon accepted keeps the queue moving, and with none the
            // queue holds. A condition names the file and key either way. MASON's own file also
            // asks for an urgent update (#1735).
            let key = "config-refused";
            let first = !d
                .landing
                .lock()
                .attention
                .contains_key(&(pid, key.to_string()));
            d.landing.lock().config_swept.remove(&pid);
            let update_text = crate::update_plan::landing_hold(d, pid, &e, first);
            let good = d.landing.lock().last_good_config.get(&pid).cloned();
            let text = update_text.unwrap_or_else(|| {
                format!(
                    "landing configuration refused: {e}; fix .mason/landing.toml on the base (the file and key named here){}",
                    if good.is_some() {
                        "; meanwhile the last configuration this daemon accepted is used"
                    } else {
                        "; tasks wait in landing until it is readable"
                    }
                )
            });
            d.landing.raise(pid, key, "landing-config-refused", &text);
            match good {
                Some(c) => c,
                None => {
                    d.landing.lock().idle_ms.remove(&pid);
                    return (waiting.len(), Some(Duration::from_secs(5)));
                }
            }
        }
    };
    // Trial merges of the waiting tasks run in the background; forming uses what is cached (#2822).
    crate::conflictpredict::refresh(d, pid, &cfg, &queued);
    // Batches of the dead daemon that can be reopened start again as they were, before anything
    // new is formed: their tasks may not go into another batch meanwhile.
    let mut hold_for_offer = false;
    for o in d.landing.offers(pid) {
        match crate::reopen::decide(&o, &queued, now_ms()) {
            crate::reopen::Decision::Wait => hold_for_offer = true,
            crate::reopen::Decision::Drop(why) => {
                crate::reopen::give_up(d, &o, &why);
                d.landing.remove_offer(pid, o.batch);
            }
            crate::reopen::Decision::Reopen => {
                // A member the batch held back, landed or parked is not in `o.tasks`.
                let members: Vec<Wait> = o
                    .tasks
                    .iter()
                    .filter_map(|(t, _)| waiting.iter().find(|w| w.task.0 == *t).cloned())
                    .collect();
                // The deferred ones wait in the queue for a later batch: say so again.
                for h in o.held_back.iter().filter(|h| h.kind == "deferred") {
                    if let Some(w) = waiting.iter().find(|w| w.task.0 == h.task) {
                        let text = format!(
                            "waits: conflicts with {} in batch #{} ({})",
                            h.mates, o.batch, h.files
                        );
                        d.progress_report(w.run, |p, now| p.set_message(&text, now));
                    }
                }
                for w in &members {
                    take(d, pid, w.task);
                }
                d.landing.remove_offer(pid, o.batch);
                crate::takeover_cost::batch(
                    d,
                    o.batch,
                    "reopened",
                    "its tasks rejoined the queue at the heads it was verified at",
                );
                d.landing.set_reopened(o);
                start(d, pid, members, cfg.clone(), "batch", None);
            }
        }
    }
    if hold_for_offer {
        d.landing.lock().idle_ms.remove(&pid);
        let left = d.landing.lock().waiting.get(&pid).map_or(0, Vec::len);
        return (left, Some(Duration::from_secs(1)));
    }
    let waiting: Vec<Wait> = d
        .landing
        .lock()
        .waiting
        .get(&pid)
        .cloned()
        .unwrap_or_default();
    if waiting.is_empty() {
        d.landing.lock().close_window.remove(&pid);
        return (0, None);
    }
    let pname = d.project(pid).map(|p| p.id.clone()).unwrap_or_default();
    let freeze = d
        .store
        .freezes()
        .ok()
        .and_then(|v| v.into_iter().find(|f| f.project == pname));
    let mut normal: Vec<Candidate> = vec![];
    // While a red fix waits (or a batch of them runs) only red fixes form batches until it is
    // on the base, and the client-only ones that cannot get in its way (#3803). A batch already
    // verifying is left to finish; the owner's force and land-now marks still stand.
    let red_tasks = red_fix_ids(d);
    let (red_lane, held) = red_lane_holds(d, pid, &waiting, &red_tasks, freeze.as_ref());
    let mut singles: Vec<(Wait, String)> = vec![];
    // Tasks that qualify to land alone under `verify = "after"`: they land together (#3131).
    let mut solos: Vec<Wait> = vec![];
    // The base tip for this pass, read (after the fetch if due) by the first task that needs it.
    let mut pass_tip: Option<Result<String, String>> = None;
    for w in &waiting {
        match flag_of(d, w).as_deref() {
            Some("force") => singles.push((w.clone(), "force".to_string())),
            // Land now (also when pressed while the task was in a batch that did not land it)
            // gets a batch of its own without waiting for the window, but not past a freeze.
            Some("now" | crate::suites::LAND_NOW_RUNNING)
                if freeze.as_ref().is_none_or(|f| f.fix_task == Some(w.task.0)) =>
            {
                singles.push((w.clone(), "now".to_string()))
            }
            _ if held.contains(&w.task.0) => {
                // Waits for the red fix: the queue looks again when its batch has ended.
                let text = "waits: a red fix lands first".to_string();
                d.progress_report(w.run, |p, now| p.set_message(&text, now));
            }
            _ => {
                // A change that breaks code already on the base goes back at once, before any
                // batch tries it (#2926).
                let mut broken = semantic_base_of(d, pid, w.task.0);
                // A task that changes the scanner is not judged by the old scanner: its
                // findings stay a note and the batch's checks decide (#3158).
                if !broken.is_empty() && changes_scanner(d, pid, &w.head) {
                    note_semantic(d, w.task, &broken);
                    broken.clear();
                }
                // The finding is a guess made by name: it no longer sends the task back (decision
                // 3127). The task stays in the queue and the batch's build decides. It is never
                // landed without that build: the solo lane builds, and a batch is verified.
                let semantic = !broken.is_empty();
                {
                    let mut g = d.landing.lock();
                    if semantic {
                        g.semantic_pending.insert(w.task, broken.clone());
                    } else {
                        g.semantic_pending.remove(&w.task);
                    }
                }
                if semantic {
                    let head = submitted_head(d, w.task).or_else(|| Some(w.head.clone()));
                    record_semantic(d, w.task, head.as_deref(), &broken);
                }
                // Frozen: only the fix passes, and for a base-red freeze only the tasks whose
                // impact pick reaches the red tests wait (#3137).
                if freeze
                    .as_ref()
                    .is_some_and(|f| f.fix_task != Some(w.task.0) && held_by_freeze(d, pid, f, w))
                {
                    continue;
                }
                // `verify = "after"`: a task tested on the base as it is lands alone, now.
                // A task the freeze does not hold (the check above) may land alone under it too
                // (#3373).
                if cfg.verify == config::Verify::After {
                    match qualifies_alone(d, pid, &cfg, w, &mut pass_tip) {
                        Ok(()) => {
                            solos.push(w.clone());
                            continue;
                        }
                        Err(why) => {
                            if not_alone_first(d, w.task.0, &w.head) {
                                tracing::info!(task = w.task.0, "not landed alone: {why}");
                            }
                        }
                    }
                }
                // Read in its own statement: a guard taken inside the literal below lives to the
                // end of the `push`, and `difficult_of` takes the same lock (a self-deadlock).
                let passed_over = d
                    .landing
                    .lock()
                    .passed_over
                    .get(&w.task.0)
                    .copied()
                    .unwrap_or(0);
                normal.push(Candidate {
                    id: w.task.0,
                    rank: w.rank,
                    ready_at: w.ready_at,
                    footprint: w.footprint.clone(),
                    apart_from: apart_of(d, pid, w.task.0),
                    predicted_apart: predicted_of(d, pid, w.task.0),
                    lane: w.footprint.lane,
                    untested: untested_debt(d, pid, w.task).is_some(),
                    passed_over,
                    difficult: difficult_of(d, pid, w.task.0, &w.footprint.files, &cfg).is_some(),
                    risk: risk_of(d, pid, w.task, &w.footprint.files),
                    red: red_tasks.contains(&w.task.0),
                });
            }
        }
    }
    if normal.is_empty() {
        // Nothing for a closed window to form.
        d.landing.lock().close_window.remove(&pid);
    }
    if normal.is_empty() && singles.is_empty() && solos.is_empty() {
        // Every waiting task is held behind a freeze: a deliberate hold, not idleness.
        d.landing.lock().idle_ms.remove(&pid);
    }
    for (w, kind) in singles {
        take(d, pid, w.task);
        start(d, pid, vec![w], cfg.clone(), &kind, None);
    }
    // A red fix and the client tasks let past it never share a batch.
    let (red_solos, other_solos): (Vec<Wait>, Vec<Wait>) = solos
        .into_iter()
        .partition(|w| red_tasks.contains(&w.task.0));
    let red_wait = start_solo_group(d, pid, &cfg, red_solos);
    let solo_wait = start_solo_group(d, pid, &cfg, other_solos).or(red_wait);
    note_overlaps(d, pid, &normal, &waiting);
    note_difficult(d, pid, &cfg, &normal, &waiting);
    let now = landing_clock(d);
    let moving = moving_tasks(d, pid);
    // `moving.len()` is what the plan sees; the setting makes the window always count.
    let others = if d.cfg.landing_window_always {
        moving.len().max(1)
    } else {
        moving.len()
    };
    let mut next_wait = None;
    let mut guard = 0;
    // The owner closed the window: the first formation counts it as elapsed. The request is
    // cleared once a batch formed (or nothing is left to form); while a running batch holds the
    // group back it stays, so the group goes as soon as it can.
    let mut closing = d.landing.lock().close_window.contains_key(&pid);
    // A pull request is merged by the host, so its batch cannot be built on one not merged.
    let speculate = if cfg.mode.uses_pr() { 0 } else { cfg.speculate };
    loop {
        guard += 1;
        let max_size = effective_max_size(d, pid, &cfg);
        let window = if closing { Duration::ZERO } else { cfg.window };
        match plan::form_batch_d(&normal, now, window, max_size, others, cfg.difficult_max) {
            Formation::Empty => {
                if closing {
                    d.landing.lock().close_window.remove(&pid);
                }
                break;
            }
            Formation::Wait(t) => {
                // Look again soon: a task that stops moving has no event to wake this.
                next_wait = Some(t.min(Duration::from_secs(1)));
                break;
            }
            Formation::Form(ids) => {
                let members: Vec<Wait> = ids
                    .iter()
                    .filter_map(|i| waiting.iter().find(|w| w.task.0 == *i).cloned())
                    .collect();
                let fp = batch_footprint(&members);
                let running: Vec<Footprint> = {
                    let g = d.landing.lock();
                    let searching = &g.searching;
                    g.running
                    .get(&pid)
                    .map(|v| {
                        let all: Vec<(Footprint, bool)> = v
                            .iter()
                            .map(|r| (
                                r.footprint.clone(),
                                searching.contains(&(Arc::as_ptr(&r.link) as usize)),
                            ))
                            .collect();
                        plan::holding_lane(&all)
                    })
                    .unwrap_or_default()
                };
                let ahead = if plan::may_run_alongside(&running, &fp, cfg.parallel) {
                    None
                } else {
                    // A running batch overlaps or the cap is reached: stack on one, or
                    // wait for it. Nothing is stacked under a freeze.
                    if speculate > 0 {
                        d.landing
                            .seed_speculation(pid, speculate, &recent_outcomes(d, pid));
                    }
                    let stack = (speculate > 0 && freeze.is_none())
                        .then(|| d.landing.stackable(pid, speculate, &fp))
                        .flatten();
                    match stack {
                        Some(a) => Some(a),
                        // In the red lane the other lane's group (a red fix, or a client one
                        // beside it) still forms: only this group waits.
                        None if red_lane => {
                            normal.retain(|c| !ids.contains(&c.id));
                            // A closed window stays closed for the next look.
                            closing = false;
                            continue;
                        }
                        None => break,
                    }
                };
                // How this batch was chosen, from the conflict graph as it stands now: after
                // the tasks leave the queue the predictions about them are dropped.
                {
                    let graph = conflict_graph(d, pid, Some(&cfg), false);
                    let rest: Vec<u64> = normal
                        .iter()
                        .map(|c| c.id)
                        .filter(|i| !ids.contains(i))
                        .collect();
                    let (mut note, held) = graph.plan_note(&ids, &rest);
                    if ids.iter().all(|i| {
                        normal
                            .iter()
                            .any(|c| c.id == *i && c.risk_class() == plan::Risk::Never)
                    }) {
                        note.push_str("; untested: hotspot rule off");
                    }
                    let mut key = ids.clone();
                    key.sort_unstable();
                    let mut g = d.landing.lock();
                    g.plans.retain(|p| p.0 != key);
                    g.plans.push((key, note, held));
                    let n = g.plans.len();
                    g.plans.drain(..n.saturating_sub(200));
                }
                for w in &members {
                    take(d, pid, w.task);
                }
                {
                    let mut g = d.landing.lock();
                    for id in plan::passed_over_by(&normal, &ids) {
                        *g.passed_over.entry(id).or_insert(0) += 1;
                    }
                    for id in &ids {
                        g.passed_over.remove(id);
                    }
                }
                normal.retain(|c| !ids.contains(&c.id));
                if closing {
                    closing = false;
                    d.landing.lock().close_window.remove(&pid);
                }
                start(d, pid, members, cfg.clone(), "batch", ahead);
            }
        }
        if guard > 64 {
            break;
        }
    }
    {
        let mut g = d.landing.lock();
        if next_wait.is_some() {
            g.collecting.insert(pid, moving);
        } else {
            g.collecting.remove(&pid);
        }
    }
    let left = d.landing.lock().waiting.get(&pid).map_or(0, Vec::len);
    (left, next_wait.or(solo_wait))
}

/// One batch for every task that qualifies alone and is not kept apart from another in it: one
/// lint, one build, one push, one post-land run (#3131). Like any batch it runs alongside the
/// running ones only when their footprints allow; otherwise the tasks stay queued and are looked
/// at again soon. Returns how long to wait before looking again.
fn start_solo_group(
    d: &Arc<Daemon>,
    pid: ProjectId,
    cfg: &LandingConfig,
    solos: Vec<Wait>,
) -> Option<Duration> {
    if solos.is_empty() {
        return None;
    }
    let mut members: Vec<Wait> = vec![];
    let mut left_out = false;
    for w in solos {
        let apart = apart_of(d, pid, w.task.0);
        if members.iter().any(|m| apart.contains(&m.task.0)) {
            left_out = true;
            continue;
        }
        members.push(w);
    }
    let fp = batch_footprint(&members);
    let running: Vec<Footprint> = {
        let g = d.landing.lock();
        let searching = &g.searching;
        g.running
            .get(&pid)
            .map(|v| {
                let all: Vec<(Footprint, bool)> = v
                    .iter()
                    .map(|r| {
                        (
                            r.footprint.clone(),
                            searching.contains(&(Arc::as_ptr(&r.link) as usize)),
                        )
                    })
                    .collect();
                plan::holding_lane(&all)
            })
            .unwrap_or_default()
    };
    if !plan::may_run_alongside(&running, &fp, cfg.parallel) {
        return Some(Duration::from_secs(1));
    }
    for w in &members {
        take(d, pid, w.task);
    }
    start(d, pid, members, cfg.clone(), "solo", None);
    // Tasks kept apart stay queued for the next group.
    left_out.then(|| Duration::from_secs(1))
}

/// Why a batch gave up on a base that kept moving under it.
/// The base moves a promoting batch has chased, for the landing view.
#[derive(Default)]
struct Chase {
    /// The base tip the batch was last folded onto.
    prev: String,
    fold: u32,
    moved: u32,
    counted: u32,
    uncounted: u32,
    commits: Vec<String>,
}

/// The state a promote starts in, before the base has moved.
fn chase_start(now_ms: u64) -> crate::batch_progress::Promote {
    crate::batch_progress::Promote {
        step: "merging".into(),
        at_ms: now_ms,
        ..Default::default()
    }
}

impl Chase {
    /// The base moved from `prev` to `tip`; `counted` says whether it touched the batch's files.
    fn note_move(&mut self, repo: &std::path::Path, tip: &str, counted: bool, _now_ms: u64) {
        self.fold += 1;
        if counted {
            self.counted += 1;
        } else {
            self.uncounted += 1;
        }
        if !self.prev.is_empty() && !tip.is_empty() {
            let range = format!("{}..{tip}", self.prev);
            if let Ok(out) = git::run(
                repo,
                &["log", "--no-merges", "-n", "5", "--format=%h %s", &range],
            ) {
                self.commits = out.lines().map(str::to_string).collect();
            }
            if let Ok(n) = git::run(repo, &["rev-list", "--count", &range]) {
                self.moved = n.trim().parse().unwrap_or(0);
            }
        }
        if !tip.is_empty() {
            self.prev = tip.to_string();
        }
    }

    fn promote(&self, step: &str, now_ms: u64) -> crate::batch_progress::Promote {
        crate::batch_progress::Promote {
            step: step.into(),
            fold: self.fold,
            commits: self.commits.clone(),
            moved: self.moved,
            counted: self.counted,
            uncounted: self.uncounted,
            at_ms: now_ms,
        }
    }
}

/// The note of a batch that was not promoted because the worktree changed after the verdict.
fn tampered_note(expected: &str, found: &str, dirty: &[String]) -> String {
    let mut parts = vec![];
    if expected != found {
        parts.push(format!(
            "HEAD is {found}, not the verified {expected} (an extra commit was made in the integration worktree)"
        ));
    }
    if !dirty.is_empty() {
        parts.push(format!(
            "uncommitted changes in the integration worktree: {}",
            dirty.join(", ")
        ));
    }
    format!(
        "nothing landed: after verification {}; a suite or script changed the tree, so nobody is blamed automatically",
        parts.join("; ")
    )
}

fn base_busy_note(max_fold: u32) -> String {
    format!("the base moved more than {max_fold} times while landing")
}

/// How long the project is still held because the environment gave no result, if it is. When
/// the time is up the hold ends and a batch may start; the alert stays until one succeeds.
fn environment_held(d: &Arc<Daemon>, pid: ProjectId) -> Option<Duration> {
    let due = *d.landing.lock().env_hold.get(&pid)?;
    let left = due.saturating_duration_since(Instant::now());
    if !left.is_zero() {
        return Some(left);
    }
    d.landing.lock().env_hold.remove(&pid);
    None
}

/// How long the project is still held for the network, if it is: at the time to look, a fetch
/// of the base is tried, and one that works ends the hold.
fn network_held(d: &Arc<Daemon>, pid: ProjectId) -> Option<Duration> {
    let due = *d.landing.lock().offline.get(&pid)?;
    let left = due.saturating_duration_since(Instant::now());
    if !left.is_zero() {
        return Some(left);
    }
    match d.fetch_remote(pid) {
        Ok(()) => {
            d.landing.lock().offline.remove(&pid);
            None
        }
        Err(e) => {
            if crate::net::is_network(&e) {
                d.net.note(now_ms(), 0);
            }
            tracing::warn!("landing waits for the network: {e}");
            d.landing.hold_network(pid, d.cfg.network_probe);
            Some(d.cfg.network_probe)
        }
    }
}

/// The project's tasks that are still on their way to landing: in a step that can lead there,
/// not held behind a blocker, paused, failed, proposed or deferred, and neither in the landing
/// queue nor in a running batch. A batch waits out its window only while there are any.
fn moving_tasks(d: &Daemon, pid: ProjectId) -> Vec<u64> {
    let Ok(w) = d.world() else {
        return vec![]; // nothing known to wait for
    };
    let g = d.landing.lock();
    let queued: HashSet<TaskId> = g
        .waiting
        .get(&pid)
        .map(|v| v.iter().map(|x| x.task).collect())
        .unwrap_or_default();
    let mut v: Vec<u64> = w
        .tasks
        .values()
        .filter(|t| t.project == pid && !t.paused)
        .filter(|t| !queued.contains(&t.id) && !g.owed.contains(&t.id))
        .filter(|t| match t.state {
            mason_core::State::Exploring
            | mason_core::State::Developing
            | mason_core::State::Testing
            | mason_core::State::Review
            | mason_core::State::Landing => true,
            mason_core::State::Queued => t.blockers.is_empty(),
            _ => false,
        })
        .map(|t| t.id.0)
        .collect();
    v.sort_unstable();
    v
}

pub(crate) fn take(d: &Arc<Daemon>, pid: ProjectId, task: TaskId) {
    if let Some(q) = d.landing.lock().waiting.get_mut(&pid) {
        q.retain(|w| w.task != task);
    }
    // The task joins a batch (or leaves landing): its wait in the queue is over.
    let open = d.landing.lock().queue_waits.remove(&task);
    if let Some((run, _)) = open {
        d.emit_for_run(task, run, EventKind::WaitEnded { task });
    }
}

/// What a batch of `members` touches. Its lane is `Clients` when every member's is: a plain
/// union from the default footprint would always say `Rust`.
fn batch_footprint(members: &[Wait]) -> Footprint {
    let mut fp = members
        .iter()
        .fold(Footprint::default(), |a, w| a.union(&w.footprint));
    if !members.is_empty()
        && members
            .iter()
            .all(|w| w.footprint.lane == plan::Lane::Clients)
    {
        fp.lane = plan::Lane::Clients;
    }
    fp
}

/// Start a batch on its own thread, in the lowest free integration slot. `ahead`: the running
/// batch it is stacked on.
fn start(
    d: &Arc<Daemon>,
    pid: ProjectId,
    members: Vec<Wait>,
    cfg: LandingConfig,
    kind: &str,
    ahead: Option<Arc<Link>>,
) {
    let fp = batch_footprint(&members);
    let red = !members.is_empty() && {
        let reds = red_fix_ids(d);
        members.iter().all(|w| reds.contains(&w.task.0))
    };
    let link = Arc::new(Link::default());
    link.set_ahead(ahead);
    // A reopened batch goes back to the worktree it was verified in.
    let want = d
        .landing
        .reopened_slot(&members.iter().map(|w| w.task.0).collect::<Vec<_>>());
    let slot = {
        let mut g = d.landing.lock();
        if g.draining && !g.survive && !g.admitted.contains(&pid) {
            // A drain began after the look at the queue: put the tasks back, start nothing.
            let q = g.waiting.entry(pid).or_default();
            for w in members {
                if !q.iter().any(|x| x.task == w.task) {
                    q.push(w);
                }
            }
            return;
        }
        let r = g.running.entry(pid).or_default();
        let free = |s: usize| r.iter().all(|x| x.slot != s);
        let slot = want
            .filter(|s| free(*s))
            .or_else(|| (0..).find(|s| free(*s)))
            .unwrap_or(0);
        r.push(Running {
            slot,
            footprint: fp,
            link: link.clone(),
            red,
        });
        g.owed.extend(members.iter().map(|w| w.task));
        slot
    };
    let d2 = d.clone();
    let kind = kind.to_string();
    let spawned = std::thread::Builder::new()
        .name(format!("batch-{slot}"))
        .spawn(move || {
            // Its CI and pull-request polls are the landing's, not another caller's.
            let _caller = mason_adapter_api::github_budget::as_caller("landing");
            // The slot is given back on every way out of this thread.
            let _slot = SlotGuard {
                d: d2.clone(),
                pid,
                link: link.clone(),
            };
            let owed: Vec<TaskId> = members.iter().map(|w| w.task).collect();
            let d3 = d2.clone();
            let panicked_link = link.clone();
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
                run_batch(d2, pid, slot, members, cfg, kind, link)
            }));
            if let Err(p) = r {
                // A batch that panics lands nothing and says why.
                crate::bg::report(&d3, &format!("landing batch {slot}"), p.as_ref());
                // Its row is closed as failed, so its tasks are no longer "in a batch" (#2920).
                let id = panicked_link
                    .batch
                    .load(std::sync::atomic::Ordering::SeqCst);
                if id != 0 {
                    if let Ok(Some(row)) = d3.store.batch(id) {
                        let _ = d3.store.set_batch(
                            id,
                            "failed",
                            &row.landed,
                            &row.parked,
                            "the landing batch panicked",
                            &row.head,
                            true,
                            now_ms(),
                        );
                    }
                }
                let open: Vec<TaskId> = {
                    let g = d3.landing.lock();
                    owed.into_iter().filter(|t| g.owed.contains(t)).collect()
                };
                for t in open {
                    deliver(
                        &d3,
                        t,
                        Verdict::Failed("internal error: the landing batch panicked".into()),
                    );
                }
            }
        });
    match spawned {
        Ok(thread) => d.shutdown.track(thread),
        Err(_) => {
            if let Some(r) = d.landing.lock().running.get_mut(&pid) {
                r.retain(|x| x.slot != slot);
            }
        }
    }
}

/// How often a stacked batch looks at the batch ahead of it.
const STACK_POLL: Duration = Duration::from_millis(100);

/// The time a batch's cause hunt has had (`on_red.cause_cap`, decision 3594).
#[derive(Default)]
struct CauseHunt {
    /// When the batch first went red, on the cause clock ([`Landing::cause_now_ms`]).
    since_ms: Mutex<Option<u64>>,
    /// The batch is in its red ladder: past the cap, what it runs stops.
    hunting: std::sync::atomic::AtomicBool,
}

impl CauseHunt {
    fn start(&self, d: &Daemon) {
        self.since_ms
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_or_insert_with(|| d.landing.cause_now_ms(d));
        self.hunting
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }

    fn pause(&self) {
        self.hunting
            .store(false, std::sync::atomic::Ordering::SeqCst);
    }

    fn over(&self, d: &Daemon, cap: Duration) -> bool {
        self.hunting.load(std::sync::atomic::Ordering::SeqCst)
            && self
                .since_ms
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_some_and(|t| {
                    u128::from(d.landing.cause_now_ms(d).saturating_sub(t)) >= cap.as_millis()
                })
    }
}

fn cap_why(cap: Duration) -> String {
    format!(
        "the cause of the red was not found within {} s (on_red.cause_cap)",
        cap.as_secs()
    )
}

/// Clears a batch's slot in `running` when its thread ends, however it ends.
struct SlotGuard {
    d: Arc<Daemon>,
    pid: ProjectId,
    link: Arc<Link>,
}

impl Drop for SlotGuard {
    fn drop(&mut self) {
        // Whatever is stacked on it hears that it ended.
        self.link.end();
        let mut g = self.d.landing.lock();
        g.searching.remove(&(Arc::as_ptr(&self.link) as usize));
        if let Some(r) = g.running.get_mut(&self.pid) {
            // By link: a slot given back early may already be another batch's.
            r.retain(|x| !Arc::ptr_eq(&x.link, &self.link));
        }
        drop(g);
        self.d.landing.wake();
        self.d.poke();
    }
}

fn run_batch(
    d2: Arc<Daemon>,
    pid: ProjectId,
    slot: usize,
    members: Vec<Wait>,
    cfg: LandingConfig,
    kind: String,
    link: Arc<Link>,
) {
    {
        {
            d2.crash.panic_point("batch");
            let tasks: Vec<(TaskId, String)> =
                members.iter().map(|w| (w.task, w.branch.clone())).collect();
            let p = d2.project(pid).expect("project exists");
            let built = (|| -> Result<_, String> {
                Ok((crate::services::ci(p)?, crate::services::host(p)?))
            })();
            match built {
                Ok((ci, host)) => Runner::new(d2.clone(), pid, slot, members, cfg, kind, link, ci, host)
                .run(tasks),
                Err(e) => {
                    for (t, _) in &tasks {
                        deliver(
                            &d2,
                            *t,
                            Verdict::Failed(format!("the project's services are not usable: {e}")),
                        );
                    }
                }
            }
        }
    }
}

fn end_reason(e: &Result<PrEnd, String>) -> Option<String> {
    match e {
        Ok(PrEnd::Closed(w)) => Some(format!("the pull request was {w}")),
        _ => None,
    }
}

enum PrEnd {
    Merged(String),
    Red,
    ChangesRequested,
    Closed(String),
    Conflict,
    BaseKeptMoving,
}

/// Cancel the CI runs of a ref MASON stops waiting on, before it is deleted (task 1108).
/// Best effort: a failure is only logged and changes no verdict or error.
pub(crate) fn cancel_runs(ci: &dyn BuildSystemAdapter, run: &str, git_ref: &str) -> usize {
    ci.cancel(run, git_ref).unwrap_or_else(|e| {
        tracing::warn!("CI on {git_ref} could not be cancelled: {}", e.detail);
        0
    })
}

/// What a batch's note says about runs cancelled on `name`; nothing when none were.
fn cancelled_note(name: &str, why: &str, n: usize) -> Option<String> {
    (n > 0).then(|| {
        format!(
            "CI on {name}: not waited for ({why}); {}",
            runs_cancelled(n)
        )
    })
}

fn runs_cancelled(n: usize) -> String {
    format!("{n} run{} cancelled", if n == 1 { "" } else { "s" })
}

/// Close the pull requests and delete the candidate refs a batch (or, with
/// `None`, every batch a dead daemon left) put on the remote. Their unfinished CI runs
/// are cancelled first, except those of `merged`, the ref of a pull request that landed.
/// A ref the network keeps from being deleted stays recorded, to be deleted when a daemon
/// next starts.
fn remove_refs(
    d: &Arc<Daemon>,
    pid: ProjectId,
    batch: Option<u64>,
    merged: Option<u64>,
    backoff: &[Duration],
) {
    let Some(p) = d.project(pid) else { return };
    let host = crate::services::host(p).ok().flatten();
    let ci = crate::services::ci(p).ok().flatten();
    let open_batches: Vec<u64> = d
        .store
        .batches(Some(p.id.as_str()), 50)
        .unwrap_or_default()
        .into_iter()
        .filter(|b| b.finished_at.is_none())
        .map(|b| b.id)
        .collect();
    for r in d.store.open_refs(&p.id).unwrap_or_default() {
        if batch.is_some_and(|b| b != r.batch) {
            continue;
        }
        if let (Some(h), Some(n), "pr") = (&host, r.number, r.kind.as_str()) {
            let _ = h.close_pr(n);
        }
        // After a restart the run of a candidate ref whose batch is still open (to be reopened)
        // is left going: the batch pushes the same commit again and `trigger` adopts the run,
        // or cancels it when the commit is another one.
        let reopens = batch.is_none() && r.kind == "ci" && open_batches.contains(&r.batch);
        if let Some((ci, _)) = ci.as_ref().filter(|_| merged != Some(r.id) && !reopens) {
            // The ref row has no commit: the runs are found by the branch.
            let n = cancel_runs(ci.as_ref(), "", &r.name);
            let why = if batch.is_some() {
                "the batch ended"
            } else {
                "the daemon restarted"
            };
            if let Some(note) = cancelled_note(&r.name, why, n) {
                let _ = d.store.append_batch_note(r.batch, &note);
            }
        }
        if let Some(remote) = &p.remote {
            if !delete_ref(d, &p.path, remote, &r.name, backoff) {
                continue;
            }
        }
        let _ = d.store.remove_ref(r.id);
    }
}

/// Delete a branch on the remote, trying again after each wait while the network fails.
/// `false`: the network kept it from being deleted, so it is still there to delete.
fn delete_ref(d: &Daemon, repo: &Path, remote: &str, name: &str, backoff: &[Duration]) -> bool {
    let r = crate::net::retry(
        backoff,
        std::thread::sleep,
        |_| d.net.note(now_ms(), 0),
        || {
            git::run(
                repo,
                &["push", remote, "--delete", &format!("refs/heads/{name}")],
            )
        },
    );
    !r.is_err_and(|e| crate::net::is_network(&e.to_string()))
}

// ---- one batch ----------------------------------------------------------------------

struct WaitingCheck<'a>(&'a Runner);

impl<'a> WaitingCheck<'a> {
    fn start(r: &'a Runner, message: &str) -> Self {
        let mut waiting = r.waiting_checks.lock().unwrap_or_else(|e| e.into_inner());
        if waiting.0 == 0 {
            let id = r.batch_id.load(std::sync::atomic::Ordering::SeqCst);
            if let Ok(Some(row)) = r.d.store.batch(id) {
                let _ = r.d.store.set_batch(
                    id,
                    "waiting",
                    &row.landed,
                    &row.parked,
                    message,
                    &row.head,
                    false,
                    now_ms(),
                );
                waiting.1 = Some(row);
                r.d.poke();
            }
        }
        waiting.0 += 1;
        Self(r)
    }
}

impl Drop for WaitingCheck<'_> {
    fn drop(&mut self) {
        let mut waiting = self
            .0
            .waiting_checks
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        waiting.0 -= 1;
        if waiting.0 == 0 {
            if let Some(row) = waiting.1.take() {
                let _ = self.0.d.store.set_batch(
                    row.id,
                    &row.phase,
                    &row.landed,
                    &row.parked,
                    &row.note,
                    &row.head,
                    false,
                    now_ms(),
                );
                self.0.d.poke();
            }
        }
    }
}

impl Runner {
    #[allow(clippy::too_many_arguments)]
    fn new(
        d: Arc<Daemon>,
        pid: ProjectId,
        slot: usize,
        members: Vec<Wait>,
        cfg: LandingConfig,
        kind: String,
        link: Arc<Link>,
        ci: Option<crate::services::Ci>,
        host: Option<Arc<dyn GitHostAdapter>>,
    ) -> Runner {
        let fps: HashMap<u64, Footprint> = members
            .iter()
            .map(|w| (w.task.0, w.footprint.clone()))
            .collect();
        let member_runs: Vec<StepRunId> = members.iter().map(|w| w.run).collect();
        let member_tasks: Vec<TaskId> = members.iter().map(|w| w.task).collect();
        Runner {
                    d,
                    ev: Default::default(),
                    race: Default::default(),
                    slot_deadline: Default::default(),
                    pid,
                    cfg,
                    slot,
                    kind,
                    fps,
                    member_runs,
                    early_runs: Default::default(),
                    deferred_runs: Default::default(),
                    waits: members,
                    member_tasks,
                    dropped: Default::default(),
                    runs: Default::default(),
                    batch_id: Default::default(),
                    steps: Default::default(),
                    step_round: Default::default(),
                    ci,
                    ci_focus: Default::default(),
                    split_delta: Default::default(),
                    picks: Default::default(),
                    cut_rest: Default::default(),
                    forced_why: Default::default(),
                    forced_run: Default::default(),
                    red_light: Default::default(),
                    whole_pending: Default::default(),
                    whole_cover: Default::default(),
                    interacts: Default::default(),
                    sub_notes: Default::default(),
                    exit_left: Default::default(),
                    ci_red_first: Default::default(),
                    redispatched: Mutex::new(None),
                    prior_note: Mutex::new(None),
                    fast_tier: std::sync::atomic::AtomicBool::new(false),
                    reused: std::sync::atomic::AtomicUsize::new(0),
                    yielded: std::sync::atomic::AtomicBool::new(false),
                    pin_cut: std::sync::atomic::AtomicBool::new(false),
                    rejudge: Default::default(),
                    hunt_restarts: Default::default(),
                    hunt: Default::default(),
                    gate_refused: Default::default(),
                    lint_clean_at: Mutex::new(None),
                    windows_clean_at: Mutex::new(None),
                    host,
                    pr: Mutex::new(None),
                    merged_ref: Mutex::new(None),
                    waiting_checks: Mutex::new((0, None)),
                    offline: Mutex::new(None),
                    stopped: Default::default(),
                    own_green: Default::default(),
                    kept: Default::default(),
                    own_red: Default::default(),
                    own_owed: Default::default(),
                    link,
                    stack: Mutex::new(None),
                }
    }
}

/// The exit suites of a landing run that were fitted (#3553): the list they ran and the batch's
/// own scripts in it.
struct FittedExit {
    suites: Vec<String>,
    list: Vec<String>,
    own: Vec<String>,
}

/// What a verification writes about the red it found (decision 3274). The ladder and the
/// search read the Runner's own; a fix-race leg has a Runner of its own, so its verifications
/// cannot overwrite the search's evidence.
#[derive(Default)]
struct Evidence {
    /// Set by the last CI or PR verdict when a red job was judged a real failure (the
    /// judge is on): the red ladder then sends the batch back without a rerun.
    real_ci_red: std::sync::atomic::AtomicBool,
    /// The jobs the last CI or PR verdict named as failed (decision 1329).
    ci_red_jobs: Mutex<Vec<String>>,
    /// Set by the last CI verdict when it was red and every failed job looked like infrastructure.
    ci_infra: Mutex<Option<String>>,
    /// The runs the search in hand made, oldest first ([`base_proof`] reads them).
    probe_runs: Mutex<Vec<BaseRun>>,
    /// The last CI red's failed jobs that have a page (task 1466).
    ci_red_pages: Mutex<Vec<crate::cifiles::RedJob>>,
    /// Set when the last verification's red came from the build floor.
    floor_red: std::sync::atomic::AtomicBool,
    /// The files the last lint red named (s691).
    lint_files: Mutex<Vec<String>>,
    /// The `file:line` places of the last red lint.
    lint_where: Mutex<String>,
    /// The whole output of the last red lint or build.
    lint_text: Mutex<String>,
    /// Set when a service could not answer: the batch (or a race leg) ends with this reason.
    service_error: Mutex<Option<String>>,
}

struct Runner {
    d: Arc<Daemon>,
    /// The red evidence of the last verification run by this Runner.
    ev: Evidence,
    /// The fix race of the round in hand, while a leg lives.
    race: Mutex<Option<Arc<RaceCell>>>,
    /// While a race leg waits for an LLM slot: when it gives up.
    slot_deadline: Mutex<Option<Instant>>,
    pid: ProjectId,
    cfg: LandingConfig,
    slot: usize,
    /// `batch`, `now` or `force`.
    kind: String,
    fps: HashMap<u64, Footprint>,
    /// The landing step runs of the batch's tasks: where its progress is shown.
    member_runs: Vec<StepRunId>,
    /// The runs of members that landed while the rest of the batch went on (#1396).
    early_runs: Mutex<Vec<StepRunId>>,
    /// The runs of members the batch deferred to the next one: the batch no longer reports on
    /// them, so its messages do not replace what they say about waiting (#2611).
    deferred_runs: Mutex<Vec<StepRunId>>,
    /// The members as they waited in the queue: a task deferred to the next batch is
    /// put back as it was, so it keeps its place.
    waits: Vec<Wait>,
    /// The batch's tasks, first by rank: the first ranks the batch's broker leases.
    member_tasks: Vec<TaskId>,
    /// Members whose run ended (canceled, retried) and that the batch has already taken out:
    /// they no longer stop its runs.
    dropped: Arc<Mutex<BTreeSet<u64>>>,
    /// Makes each suite run's host id its own: a host id names one run.
    runs: std::sync::atomic::AtomicU64,
    batch_id: std::sync::atomic::AtomicU64,
    /// The landing step the batch is in (#2657): reporting only.
    steps: Mutex<StepTrack>,
    /// The verification round the batch is in, as its steps are recorded.
    step_round: std::sync::atomic::AtomicU64,
    ci: Option<crate::services::Ci>,
    /// While a split of a red batch runs: the CI jobs that were red. Each half is judged by
    /// those jobs alone, and its local suites and lint (green over the whole batch) are not run.
    ci_focus: Mutex<Option<Vec<String>>>,
    /// While the re-check after a split runs (#2262): each batch-tier suite's pick over what the
    /// parked tasks changed, or `None` for a suite with nothing to run but the red tests.
    split_delta: Mutex<Option<BTreeMap<String, Option<mason_testing::Suite>>>>,
    /// What `narrowed_def` last picked for each narrowed batch-tier suite: the suite as it ran
    /// and the groups of its pick. A cut-off run's rerun starts from these (decision 2463).
    picks: Mutex<BTreeMap<String, (mason_testing::Suite, Vec<String>)>>,
    /// While the rerun of a cut-off run goes: each suite's pick without the groups that had
    /// finished green.
    cut_rest: Mutex<BTreeMap<String, CutRest>>,
    /// Why the batch tier runs whole for this batch (`whole_every`, #2388), once a run was forced.
    forced_why: Mutex<Option<String>>,
    /// Set by `narrowed_def` when the run being set up is a forced whole one.
    forced_run: std::sync::atomic::AtomicBool,
    /// Set while the run being set up is a red-fix batch that may run less than the full set
    /// (`red_light`): no forced whole run, no exit-coverage map picks.
    red_light: std::sync::atomic::AtomicBool,
    /// What the latest forced whole run proved, lifted only after the batch has landed.
    whole_pending: Mutex<crate::whole_every::Pending>,
    /// The forced whole run this batch already finished, and over which base tip: the other
    /// sub-batches of a split are not forced whole again over that base.
    whole_cover: Mutex<Option<crate::whole_every::Cover>>,
    /// Tasks of a split that break the red only together with tasks that landed ahead of them
    /// (the interaction of two halves that were each green): each with the tasks it breaks it
    /// with. Read by `settle_pin` for the message the task is sent back with.
    interacts: Mutex<HashMap<u64, Vec<u64>>>,
    /// What each sub-batch of a split ran and decided (probe of the red test(s), finish of what
    /// the red round had not proven, landed early), for the batch's note.
    sub_notes: Mutex<Vec<String>>,
    /// Exit scripts the landing tier left out or cut (#3553): owed to the post-land run once the
    /// batch has landed.
    exit_left: Mutex<BTreeSet<String>>,
    /// The CI jobs the batch's full verification was red in, kept before any rerun overwrites
    /// `ci_red_jobs` (a rerun may run a local suite of the same name and be red in that).
    ci_red_first: Mutex<Vec<String>>,
    /// The batch being verified had every task's testing skipped: `verify` runs the suites' fast
    /// unit tier after the build floor (s509).
    fast_tier: std::sync::atomic::AtomicBool,
    /// Own-test commands already green over a tree (tree, command): Land now keeps them.
    own_green: Arc<Mutex<BTreeSet<(String, String)>>>,
    /// Set while a part of the landing minimum waits or runs: see [`crate::remote::Kept`].
    kept: Mutex<crate::remote::Kept>,
    /// The members whose own test failed in the last minimum run (decision 3472).
    own_red: Mutex<Vec<OwnRed>>,
    /// Own tests the last minimum run did not run, per task and suite: owed after the merge.
    own_owed: Mutex<Vec<(u64, String, String)>>,
    /// Run results taken from an earlier batch over the same base and task heads (s705).
    reused: std::sync::atomic::AtomicUsize,
    /// Set when a split search stopped at a run boundary because an update is taking over.
    yielded: std::sync::atomic::AtomicBool,
    /// A split stopped before it had an answer because an update is waiting (it is read and
    /// cleared by [`Runner::pin_cut`]); an answer it did reach is settled first (#2014).
    pin_cut: std::sync::atomic::AtomicBool,
    /// The red round's red as the known-red ledger stands (s3879); `None` outside one.
    rejudge: Mutex<Option<crate::landing_rejudge::Rejudge>>,
    /// Splits started over because the ledger changed: keeps their run ids apart.
    hunt_restarts: std::sync::atomic::AtomicU32,
    /// The clock of the cause hunt (`on_red.cause_cap`).
    hunt: Arc<CauseHunt>,
    /// The fix-forward's commit was refused by a gate: the hunt ends.
    gate_refused: std::sync::atomic::AtomicBool,
    /// The commit the lint tier last ran clean on, every suite of it run to the end (R9): what
    /// `mason/lint` may be posted for.
    lint_clean_at: Mutex<Option<String>>,
    /// The commit the `windows-check` suite last passed on in this batch's verification.
    windows_clean_at: Mutex<Option<String>>,
    host: Option<Arc<dyn GitHostAdapter>>,
    /// The pull request the batch is about to merge (pr modes).
    pr: Mutex<Option<OpenPr>>,
    /// The candidate ref of the pull request that landed: its runs are not cancelled.
    merged_ref: Mutex<Option<u64>>,
    /// Checks in parallel split probes share the batch row while they wait.
    waiting_checks: Mutex<(usize, Option<mason_store::BatchRow>)>,
    /// Set when the network stopped the batch (#1185): why, and how long to hold the next one.
    /// The batch then waits with its tasks instead of failing them.
    offline: Mutex<Option<(String, Duration)>>,
    /// The batch's one CI re-dispatch for want of a runner (s1470): what the batch's note says
    /// of it. Kept in every note the batch records from then on.
    redispatched: Mutex<Option<String>>,
    /// The note a reopened batch had when it had already landed or parked members (#3898): every
    /// later note keeps it.
    prior_note: Mutex<Option<String>>,
    /// What Land now stopped in this batch's verification (`suite:NAME`, `ci:NAME`): the
    /// members owe it as deferred debts once they land.
    stopped: Arc<Mutex<BTreeSet<String>>>,
    /// This batch's side of the stack: what it tells the batches behind it.
    link: Arc<Link>,
    /// Set while the batch's tree is built on a batch that has not landed (task 1385).
    stack: Mutex<Option<Arc<Stack>>>,
}

#[derive(Clone, Debug)]
struct OpenPr {
    number: u64,
    branch: String,
    ref_id: u64,
}

fn task_is_open(s: mason_core::State) -> bool {
    !matches!(
        s,
        mason_core::State::Landed | mason_core::State::Canceled | mason_core::State::Failed
    )
}

/// Whether `title` names the failing test `name` as a whole name: a full test path (it has
/// `::`) or an exit-script id (`s` and digits), with no letter, digit or `_` next to it. A bare
/// word that is no test path (`build`, `lint`, a suite name) names nothing, so it never covers
/// a title that merely contains it.
fn covers_name(title: &str, name: &str) -> bool {
    let script = name.len() > 1
        && name.starts_with('s')
        && name[1..].bytes().all(|b| b.is_ascii_digit());
    if !(name.contains("::") || script) {
        return false;
    }
    let word = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    let bytes = title.as_bytes();
    title.match_indices(name).any(|(i, m)| {
        let before = i == 0 || !word(bytes[i - 1]);
        let after = bytes.get(i + m.len()).is_none_or(|b| !word(*b));
        before && after
    })
}

/// Tasks (id, title, state) whose title names `test` as a whole name.
fn naming<'a>(
    tasks: &'a [(u64, String, mason_core::State)],
    test: &'a str,
) -> impl Iterator<Item = &'a (u64, String, mason_core::State)> {
    tasks.iter().filter(move |t| covers_name(&t.1, test))
}

/// An open task whose title names every failing test: the fix already filed (none when no
/// test name is known).
fn open_fix_covering(
    tasks: &[(u64, String, mason_core::State)],
    failing: &[String],
) -> Option<u64> {
    if failing.is_empty() {
        return None;
    }
    let first = naming(tasks, &failing[0]).find(|t| task_is_open(t.2))?;
    failing
        .iter()
        .all(|n| naming(tasks, n).any(|t| t.0 == first.0))
        .then_some(first.0)
}

/// The body of the fix task a base-red batch files: the failing tests with their first panic
/// or error lines (about 40 lines at most), the base commit, the batch, the tasks whose
/// titles name the same tests, and where the suite logs are.
fn base_fix_body(
    why: &str,
    batch_id: u64,
    commit: &str,
    failing: &std::collections::BTreeMap<String, Vec<String>>,
    notes: &[String],
    log_dir: &Path,
    tasks: &[(u64, String, mason_core::State)],
) -> String {
    let mut out = format!("{why}.\n\nBatch: #{batch_id}\nBase commit: {commit}\n");
    let names: Vec<&String> = failing.values().flatten().collect();
    if !names.is_empty() {
        out.push_str("\nFailing tests:\n");
        for (suite, ts) in failing {
            for t in ts {
                out.push_str(&format!("- {t} (suite {suite})\n"));
            }
        }
    }
    let all: Vec<&str> = notes.iter().flat_map(|n| n.lines()).collect();
    let key = |l: &&str| {
        let low = l.to_lowercase();
        low.contains("panicked")
            || low.contains("assert")
            || low.contains("error")
            || names.iter().any(|n| l.contains(n.as_str()))
    };
    let mut picked: Vec<&str> = all.iter().copied().filter(key).take(40).collect();
    if picked.is_empty() {
        picked = all.iter().copied().take(40).collect();
    }
    if !picked.is_empty() {
        out.push_str("\nFirst panic or error lines:\n");
        for l in picked {
            out.push_str(&format!("    {l}\n"));
        }
    }
    let mut rel: Vec<String> = vec![];
    for n in &names {
        for t in naming(tasks, n) {
            let line = format!("- #{} \"{}\" ({:?})", t.0, t.1, t.2);
            if !rel.contains(&line) {
                rel.push(line);
            }
        }
    }
    if !rel.is_empty() {
        out.push_str("\nTasks that name the same test:\n");
        out.push_str(&rel.join("\n"));
        out.push('\n');
    }
    out.push_str(&format!("\nSuite logs: {}\n", log_dir.display()));
    out
}

/// What a split red batch came to.
enum Settled {
    /// Tasks sent back; the batch's note.
    Parked(String),
    /// A base red: why nothing lands.
    Base(String),
    /// The search said "the base's own" but no run of the base alone shows it: the red is the
    /// batch's, nothing is frozen, and the ladder goes on to its next rung. The reason.
    Inconclusive(String),
}

struct Parked {
    task: u64,
    reason: String,
    feedback: String,
    /// Parked for a conflict with the base or the batch, not for anything red.
    conflict: bool,
}

impl Parked {
    fn verdict(&self) -> Verdict {
        let (reason, feedback) = (self.reason.clone(), self.feedback.clone());
        if self.conflict {
            Verdict::Conflict { reason, feedback }
        } else {
            Verdict::SentBack { reason, feedback }
        }
    }
}

impl Runner {
    fn project(&self) -> &crate::config::ProjectCfg {
        self.d.project(self.pid).expect("project exists")
    }

    fn int_wt(&self) -> PathBuf {
        self.d
            .cfg
            .landing_dir()
            .join(format!("{}-b{}", self.project().id, self.slot))
    }

    /// Show each member's landing record where the batch is: `done` of the batch's steps
    /// (the planned ones that are not skipped) and a message naming the step. The unit stays
    /// `phases`: it marks a landing record. Deferred members (#2611) are not written to.
    fn members_progress(&self, done: u64, total: u64, msg: &str) {
        for run in &self.live_runs() {
            self.d.progress_report(*run, |p, now| {
                let before = (p.done, p.total, p.unit.clone());
                p.unit = "phases".into();
                p.done = Figure::counted(done);
                p.total = Figure::reported(total);
                let mut c = if before == (p.done, p.total, p.unit.clone()) {
                    Change::None
                } else {
                    Change::Urgent
                };
                if p.set_message(msg, now) == Change::Urgent {
                    c = Change::Urgent;
                }
                if c != Change::None {
                    p.updated_at_ms = now;
                }
                c
            });
        }
    }

    /// The batch's recorded step entries, oldest first.
    fn step_rows(&self, batch: u64) -> Vec<mason_core::landing_step::Entry> {
        step_entries(&self.d.store.batch_steps(batch).unwrap_or_default())
    }

    /// Enter a landing step (reporting only: no decision reads it). Ends the step the batch was
    /// in, records the new one and tells the members. The checks a verification round runs do
    /// not move a batch that is finding the cause of a red, waiting for the batch ahead,
    /// promoting or past landing: the red ladder's reruns and the re-check after the base moved
    /// call the same functions.
    fn step(&self, id: StepId) {
        let batch = self.batch_id.load(std::sync::atomic::Ordering::SeqCst);
        if batch == 0 {
            return;
        }
        let round = self.step_round.load(std::sync::atomic::Ordering::SeqCst);
        {
            let mut g = self.steps.lock().unwrap_or_else(|e| e.into_inner());
            if g.current == Some((id, round)) {
                return;
            }
            if id.is_check()
                && matches!(
                    g.current.map(|c| c.0),
                    Some(
                        StepId::FindingCause
                            | StepId::Fixing
                            | StepId::WaitingAhead
                            | StepId::Promoting
                            | StepId::PostLand
                    )
                )
            {
                return;
            }
            let now = now_ms();
            let outcome = if id == StepId::FindingCause {
                "failed"
            } else {
                "done"
            };
            let _ = self.d.store.end_batch_step(batch, outcome, now);
            let _ = self.d.store.add_batch_step(batch, id.id(), round, now);
            g.current = Some((id, round));
        }
        crate::batch_progress::enter_note(batch, id.id());
        self.step_progress(batch, id);
        self.d.poke();
    }

    /// The batch is in step `id` now (a check that runs inside another step does not count).
    fn in_step(&self, id: StepId) -> bool {
        self.steps
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .current
            .is_some_and(|c| c.0 == id)
    }

    /// Say what the batch is doing in step `id` and how far along it is (#2658). Reporting only:
    /// nothing reads it but the views.
    fn note(&self, id: StepId, detail: &str, figure: Option<(u64, u64, &str, bool)>) {
        let batch = self.batch_id.load(std::sync::atomic::Ordering::SeqCst);
        if batch != 0 && self.in_step(id) {
            crate::batch_progress::set_note(batch, id.id(), detail, figure);
            self.d.poke();
        }
    }

    /// The suites a step is about to run, each with its tier, for "suite k of n" (#2658).
    fn plan_step_suites(&self, id: StepId, names: &[String], tier: impl Fn(&str) -> String) {
        let batch = self.batch_id.load(std::sync::atomic::Ordering::SeqCst);
        if batch != 0 && self.in_step(id) {
            let planned: Vec<(String, String)> =
                names.iter().map(|n| (n.clone(), tier(n))).collect();
            crate::batch_progress::plan_suites(batch, id.id(), &planned);
        }
    }

    /// Suite `k` (1-based) of `n` in a step that runs its suites one after another (#2658).
    fn suite_k_of_n(&self, id: StepId, k: usize, n: usize, name: &str) {
        self.note(
            id,
            &format!("suite {k} of {n}: {name}"),
            Some((k.saturating_sub(1) as u64, n as u64, "suites", false)),
        );
    }

    /// The tier of a batch-tier suite: clients, exit or batch.
    fn tier_name(&self, suite: &str) -> String {
        if self
            .cfg
            .clients_suites()
            .is_some_and(|t| t.contains(&suite.to_string()))
        {
            "clients"
        } else if self
            .cfg
            .exit_suites()
            .is_some_and(|t| t.contains(&suite.to_string()))
        {
            "exit"
        } else {
            "batch"
        }
        .into()
    }

    fn step_progress(&self, batch: u64, id: StepId) {
        let views = steps_view(&self.step_rows(batch));
        if let Some((i, n)) = place(&views, id) {
            self.members_progress(
                u64::from(i) - 1,
                u64::from(n),
                &format!("batch: step {i} of {n}, {}", id.name()),
            );
        }
    }

    /// The batch has landed: every member's record is complete.
    fn steps_landed(&self) {
        let batch = self.batch_id.load(std::sync::atomic::Ordering::SeqCst);
        let n = place(&steps_view(&self.step_rows(batch)), StepId::Promoting)
            .map_or(1, |(_, n)| u64::from(n));
        self.members_progress(n, n, "batch: landed");
    }

    /// Record which of a verification's optional steps apply, once `suites_for` has decided
    /// what runs: the others are reported as skipped, not pending.
    fn plan_steps(&self, suites: &[String]) {
        let batch = self.batch_id.load(std::sync::atomic::Ordering::SeqCst);
        if batch == 0 {
            return;
        }
        let ci = self.cfg.mode.uses_candidate_ref() || self.cfg.mode.uses_pr();
        let mut skipped: Vec<&str> = vec![];
        if self.cfg.tier("lint").is_none() {
            skipped.push(StepId::Lint.id());
        }
        if ci || self.cfg.batch_suites().is_some() {
            skipped.push(StepId::Build.id());
        }
        if suites.is_empty() {
            skipped.push(StepId::Suites.id());
        }
        if !self.fast_tier.load(std::sync::atomic::Ordering::SeqCst) {
            skipped.push(StepId::Fast.id());
        }
        if !ci {
            skipped.push(StepId::Ci.id());
        }
        let round = self.step_round.load(std::sync::atomic::Ordering::SeqCst);
        let _ = self
            .d
            .store
            .set_batch_plan(batch, round, &skipped, now_ms());
    }

    /// What the batch is waiting on, as each member's message.
    fn say(&self, msg: &str) {
        for run in &self.live_runs() {
            self.d
                .progress_report(*run, |p, now| p.set_message(msg, now));
        }
    }

    /// The host's checks, finished out of listed, as a sub-count of each member.
    fn checks(&self, c: &CheckCounts) {
        let msg = c.running.as_ref().map(|r| format!("check running: {r}"));
        for run in &self.live_runs() {
            self.d.progress_sub(*run, "checks", msg.clone(), |s| {
                s.unit = "checks".into();
                s.done = Figure::reported(c.done);
                s.total = Figure::reported(c.total);
                s.jobs = c.jobs.as_ref().map(breakdown);
            });
        }
        if let Some(j) = &c.jobs {
            self.say(&format!("checks: {}", jobs_summary(j)));
        }
        // The step's own figure, for pages that show no CI of a PR-mode batch (#2658).
        self.note(
            StepId::Ci,
            &format!("{} of {} PR checks finished", c.done, c.total),
            Some((c.done, c.total, "checks", false)),
        );
    }

    /// A CI's jobs, one sub-count per workflow (jobs finished of jobs listed, told apart by
    /// state) and a message with the sum. Reporting only; no verdict reads it.
    fn ci_jobs(&self, what: &str, detail: &[CiRunJobs]) {
        if detail.is_empty() {
            return;
        }
        let mut sum = CiJobCounts::default();
        for w in detail {
            sum.merge(&w.jobs);
            for run in &self.live_runs() {
                self.d.progress_sub(*run, &w.workflow, None, |s| {
                    s.unit = "jobs".into();
                    s.done = Figure::reported(w.jobs.succeeded + w.jobs.failed);
                    s.total = Figure::reported(w.jobs.total);
                    s.jobs = Some(breakdown(&w.jobs));
                });
            }
        }
        if sum.total > 0 {
            self.say(&format!("CI on {what}: {}", jobs_summary(&sum)));
            self.note(
                StepId::Ci,
                &format!(
                    "{} of {} CI jobs finished",
                    sum.succeeded + sum.failed,
                    sum.total
                ),
                Some((sum.succeeded + sum.failed, sum.total, "jobs", false)),
            );
        }
    }

    /// A poll got an answer and the work is still going: restart the quiet clock.
    fn alive(&self, poll_s: u64) {
        for run in &self.live_runs() {
            self.d
                .progress_report(*run, |p, now| p.heartbeat(now, poll_s.saturating_mul(1000)));
        }
    }

    /// The member runs the batch still reports on: those not deferred out of it.
    fn live_runs(&self) -> Vec<StepRunId> {
        let gone = self.deferred_runs.lock().unwrap_or_else(|e| e.into_inner());
        self.member_runs
            .iter()
            .filter(|r| !gone.contains(r))
            .copied()
            .collect()
    }

    /// The run that shows the batch's suites (the first member's); the others are mirrored.
    fn sink(&self) -> Option<StepRunId> {
        // A member that landed early (#1396) has no running step to show anything on.
        let early = self.early_runs.lock().unwrap_or_else(|e| e.into_inner());
        self.member_runs
            .iter()
            .find(|r| !early.contains(r))
            .or_else(|| self.member_runs.first())
            .copied()
    }

    /// Copy the suite sub-counts of the sink run to the other members until `stop`.
    fn mirror(&self, stop: &std::sync::atomic::AtomicBool) {
        use std::sync::atomic::Ordering::SeqCst;
        let Some(lead) = self.sink() else { return };
        loop {
            let last = stop.load(SeqCst);
            if let Some(p) = self.d.progress_of(lead.0) {
                for run in self.member_runs.iter().filter(|r| **r != lead) {
                    for s in p.subs.iter().filter(|s| s.name != "checks") {
                        self.d.progress_sub(*run, &s.name, None, |x| *x = s.clone());
                    }
                }
            }
            if last {
                return;
            }
            std::thread::sleep(Duration::from_millis(250));
        }
    }

    fn point(&self, p: &str) {
        let c = &self.d.crash;
        c.point(p);
        // The names of the single-task lander's boundaries still mean something.
        match p {
            "batch_merged" => {
                c.point("land_after_fetch");
                c.point("land_after_ff");
            }
            "batch_after_promote" => c.point("land_after_push"),
            _ => {}
        }
    }

    fn stack(&self) -> Option<Arc<Stack>> {
        self.stack.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn set_stack(&self, s: Option<Arc<Stack>>) {
        *self.stack.lock().unwrap_or_else(|e| e.into_inner()) = s;
    }

    /// Why nothing this batch runs now counts, if it is stacked and the batch ahead no longer
    /// holds what it was built on.
    fn superseded(&self) -> Option<String> {
        self.stack().and_then(|s| s.lost())
    }

    /// "waiting for batch #N (step <name>)": the batch ahead and the step it is in (#2658).
    fn ahead_words(&self, n: u64) -> String {
        let step = self
            .d
            .store
            .batch_steps(n)
            .ok()
            .map(|rows| step_entries(&rows))
            .and_then(|e| mason_core::landing_step::current(&e).map(|c| c.step.name().to_string()));
        crate::batch_progress::ahead_text(n, step.as_deref())
    }

    /// What to build on: the merge commit of the nearest batch ahead that has not gone red,
    /// waiting for one that is assembling, or `None` for the base. Batches that went red or
    /// landed nothing are passed over for the one ahead of them.
    fn stack_target(&self) -> Option<Arc<Stack>> {
        let mut at = self.link.ahead();
        let mut beat = Instant::now();
        let mut noted = false;
        let found = loop {
            let Some(l) = at.clone() else { break None };
            match l.tip() {
                // In the base already, with all that was ahead of it.
                Tip::Done(Some(_)) => break None,
                Tip::Verifying(sha) if !l.failed() => {
                    break Some(Arc::new(Stack {
                        ahead: l,
                        sha,
                        lost: Default::default(),
                    }))
                }
                Tip::Assembling if !l.failed() => {
                    if self.d.is_shutting_down() || self.d.landing.holds_batch_work(self.pid) {
                        break None;
                    }
                    if beat.elapsed() >= Duration::from_secs(5) || !noted {
                        self.alive(5);
                        beat = Instant::now();
                        noted = true;
                        let n = l.batch.load(std::sync::atomic::Ordering::SeqCst);
                        self.note(StepId::Forming, &self.ahead_words(n), None);
                    }
                    std::thread::sleep(STACK_POLL);
                }
                _ => at = l.ahead(),
            }
        };
        self.link.set_ahead(found.as_ref().map(|s| s.ahead.clone()));
        found
    }

    /// Wait until the batch ahead has landed what this tree was built on (`true`) or no longer
    /// can (`false`). Nothing of a stacked tree is acted on before this.
    fn wait_for_ahead(&self, s: &Stack) -> bool {
        let n = s.ahead.batch.load(std::sync::atomic::Ordering::SeqCst);
        self.say(&format!(
            "batch #{}: stacked on batch #{n}, waiting for it to land",
            self.batch_id.load(std::sync::atomic::Ordering::SeqCst)
        ));
        self.note(StepId::WaitingAhead, &self.ahead_words(n), None);
        let mut beat = Instant::now();
        loop {
            if self.d.is_shutting_down() || s.lost().is_some() {
                return false;
            }
            if s.landed() {
                return true;
            }
            if beat.elapsed() >= Duration::from_secs(5) {
                self.alive(5);
                beat = Instant::now();
                self.note(StepId::WaitingAhead, &self.ahead_words(n), None);
            }
            std::thread::sleep(STACK_POLL);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn record(
        &self,
        id: u64,
        phase: &str,
        landed: &[u64],
        parked: &[Parked],
        note: &str,
        head: &str,
        done: bool,
    ) {
        let l = landed
            .iter()
            .map(u64::to_string)
            .collect::<Vec<_>>()
            .join(",");
        let p = parked
            .iter()
            .map(|x| x.task.to_string())
            .collect::<Vec<_>>()
            .join(",");
        match phase {
            // The steps record the other phases as they are entered (#2657).
            "promoting" => self.step(StepId::Promoting),
            "landed" => self.steps_landed(),
            // The fix-forward rung is inside the finding-cause step: its message stays.
            "fixing" => {
                self.say("batch: fixing forward");
                self.step(StepId::Fixing);
            }
            _ => {}
        }
        let note = match &*self.redispatched.lock().unwrap_or_else(|e| e.into_inner()) {
            Some(r) if note.is_empty() => r.clone(),
            Some(r) if !note.contains(r.as_str()) => format!("{r}; {note}"),
            _ => note.to_string(),
        };
        let note = match &*self.prior_note.lock().unwrap_or_else(|e| e.into_inner()) {
            Some(prior) if note.is_empty() => prior.clone(),
            Some(prior) if !note.contains(prior.as_str()) => format!("{prior}; {note}"),
            _ => note,
        };
        let _ = self
            .d
            .store
            .set_batch(id, phase, &l, &p, &note, head, done, now_ms());
        self.d.poke();
    }

    /// Test hook (#2597): while the file named by `MASON_TEST_HOLD_BEFORE_FINISH` exists, the
    /// batch waits here, after its verdicts and before its final row. Unset in production.
    fn gate_before_finish(&self) {
        if let Ok(f) = std::env::var("MASON_TEST_HOLD_BEFORE_FINISH") {
            while std::path::Path::new(&f).exists() {
                if self.d.wait_for_shutdown(Duration::from_millis(20)) {
                    return;
                }
            }
        }
    }

    fn run(&self, tasks: Vec<(TaskId, String)>) {
        self.run_inner(tasks);
        // The runner is done, post-land tier included: the batch ends (#2657).
        let batch = self.batch_id.load(std::sync::atomic::Ordering::SeqCst);
        if batch == 0 {
            return;
        }
        let phase = self
            .d
            .store
            .batch(batch)
            .ok()
            .flatten()
            .map(|b| b.phase)
            .unwrap_or_default();
        if mason_core::landing_step::ENDINGS.contains(&phase.as_str()) {
            let now = now_ms();
            let _ = self.d.store.end_batch_step(batch, "done", now);
            let round = self.step_round.load(std::sync::atomic::Ordering::SeqCst);
            let _ = self
                .d
                .store
                .add_batch_step(batch, StepId::Ended.id(), round, now);
            let _ = self.d.store.end_batch_step(batch, &phase, now);
            self.d.poke();
        }
    }

    fn run_inner(&self, tasks: Vec<(TaskId, String)>) {
        let d = &self.d;
        let p = self.project().clone();
        let ids: Vec<u64> = tasks.iter().map(|t| t.0 .0).collect();
        let listed = ids.iter().map(u64::to_string).collect::<Vec<_>>().join(",");
        // The base before anything of this batch lands (#3567).
        let mut started_tip = git::rev_parse(&p.path, &p.base_ref()).unwrap_or_default();
        let mut reopen = d.landing.take_reopened(&ids);
        let added = match &reopen {
            Some(o) => d
                .store
                .append_batch_note(o.batch, "reopened after a restart")
                .map(|()| o.batch),
            None => d.store.add_batch(&p.id, &listed, now_ms()),
        };
        let Ok(batch_id) = added else {
            for (t, _) in &tasks {
                deliver(
                    d,
                    *t,
                    Verdict::Failed("the batch could not be recorded".into()),
                );
            }
            return;
        };
        self.batch_id
            .store(batch_id, std::sync::atomic::Ordering::SeqCst);
        self.link
            .batch
            .store(batch_id, std::sync::atomic::Ordering::SeqCst);
        // A testing pause (#2812) is named on the batch: its size and that whole runs wait.
        if reopen.is_none() {
            if let Some(tp) = crate::testing_pause::active(d, self.pid) {
                let _ = d
                    .store
                    .append_batch_note(batch_id, &crate::testing_pause::note(&tp));
            }
        }
        self.point("batch_formed");
        // A reopened batch: the step the old daemon left open ended with it, and the step is
        // entered again (#2657). A new batch starts in `forming`.
        match reopen.as_ref() {
            Some(o) => {
                self.step_round
                    .store(o.round.max(1), std::sync::atomic::Ordering::SeqCst);
                let left = d
                    .store
                    .end_batch_step(batch_id, mason_core::landing_step::INTERRUPTED, now_ms())
                    .ok()
                    .flatten();
                match left.and_then(|(s, _)| StepId::from_id(&s)) {
                    Some(prev) if prev != StepId::Ended => self.step(prev),
                    _ => self.step(StepId::Forming),
                }
            }
            None => self.step(StepId::Forming),
        }
        let def = d.current_def(self.pid);
        let remote = if self.cfg.mode.local_only() {
            None
        } else {
            p.remote.as_deref()
        };
        let int_wt = self.int_wt();
        let int_branch = format!("mason/int/{}/b{batch_id}", p.id);
        let resolver_agent =
            crate::conflictagent::for_project(d, self.pid, self.cfg.agent_resolver);
        // A conflict resolution is inspected like a change to the project's own rules (task 2393):
        // a protected path or a weakening finding holds the task for the owner.
        let protect_extra: Vec<String> = p
            .self_cfg
            .as_ref()
            .map(|c| c.protect.clone())
            .unwrap_or_default();
        let resolution_check = |task: u64, files: &[String], diff: &str| -> Result<(), String> {
            let found = crate::protect::inspect(files, diff, &protect_extra);
            if found.clean() {
                return Ok(());
            }
            let hash = crate::protect::diff_hash(diff);
            if let Some(note) =
                crate::selfguard::migrations_resolution_approved(&int_wt, &found, &self.cfg)
            {
                let head = format!("resolution:{hash}");
                let reasons = format!(
                    "{}{}",
                    crate::selfguard::RESOLUTION_HOLD,
                    found.short(&format!("mason task show {task}"))
                );
                if d.store.put_hold(task, &head, &hash, &reasons, now_ms()).is_ok() {
                    let _ = d.store.approve_hold(
                        task,
                        crate::selfguard::MIGRATIONS_APPROVER,
                        now_ms(),
                    );
                    crate::attention::intervene(
                        d,
                        "standing_approval_migrations",
                        Some(TaskId(task)),
                        crate::selfguard::MIGRATIONS_APPROVER,
                        &note,
                        "",
                    );
                    return Ok(());
                }
            }
            if d.store
                .hold(task)
                .ok()
                .flatten()
                .is_some_and(|h| h.approved_by.is_some() && h.diff_hash == hash)
            {
                return Ok(());
            }
            let mut why = format!(
                "{}{}",
                crate::selfguard::RESOLUTION_HOLD,
                found.short(&format!("mason task show {task}"))
            );
            // A conflict resolution exists only inside the batch, so it has no branch head of
            // its own: keep the head of the task's current hold, else name the resolution.
            let head = d
                .store
                .hold(task)
                .ok()
                .flatten()
                .map(|h| h.head)
                .filter(|h| !h.is_empty())
                .unwrap_or_else(|| format!("resolution:{hash}"));
            // The trust reviewer judges it first (#2940): approved, the resolution stands and the
            // merge goes on; an objection holds it as before, with the reviewer's words.
            if let Some(cfg) = p
                .self_cfg
                .as_ref()
                .filter(|c| c.review == crate::config::ReviewBy::Agent)
            {
                let changed: Vec<crate::protect::Changed> = files
                    .iter()
                    .map(|f| crate::protect::Changed {
                        path: f.clone(),
                        added: false,
                    })
                    .collect();
                let subject = crate::trustreview::Subject::landing(
                    d,
                    &p,
                    &int_wt,
                    format!("task #{task}'s conflict resolution"),
                    crate::trustreview::Subject::resolution_key(batch_id, task),
                    (1 << 62) | task,
                    crate::trustreview::Subject::task_text(d, task)
                        .into_iter()
                        .collect(),
                    "This is how a conflict between the task and the base was resolved while \
                     the landing batch was assembled; the diff is the resolution's own."
                        .to_string(),
                );
                match crate::trustreview::judge(
                    &subject,
                    &found,
                    &changed,
                    diff,
                    &head,
                    cfg.review_model.as_deref(),
                ) {
                    crate::trustreview::Judged::Approved(r) => {
                        let reasons = format!(
                            "{why}\nreviewer {} approved: {}",
                            r.model,
                            r.summary.replace('\n', " ")
                        );
                        if d.store.put_hold(task, &head, &hash, &reasons, now_ms()).is_ok() {
                            let _ = d.store.approve_hold(
                                task,
                                &format!("{}{}", crate::submit::REVIEWER_PREFIX, r.model),
                                now_ms(),
                            );
                        }
                        return Ok(());
                    }
                    crate::trustreview::Judged::Refused(text)
                    | crate::trustreview::Judged::Unavailable(text) => {
                        why = format!("{why}; {text}");
                    }
                }
            }
            let _ = d.store.put_hold(task, &head, &hash, &why, now_ms());
            Err(why)
        };
        let batch = Batch {
            check: Some(&resolution_check),
            repo: &p.path,
            int_wt: &int_wt,
            int_branch: &int_branch,
            base: &p.base,
            remote,
            resolver: self.cfg.resolver.as_deref(),
            json_union: &self.cfg.json_union,
            known: &self.cfg.resolve,
            agent: resolver_agent
                .as_ref()
                .map(|a| a as &dyn mason_landing::agent::ConflictAgent),
            max_fold: self.cfg.max_fold,
            push_backoff: &d.cfg.network_backoff,
        };
        let member_ids: Vec<u64> = tasks.iter().map(|(t, _)| t.0).collect();
        // Each merge and each resolver outcome is progress of the forming phase (task 2818).
        let forming_progress = |a: &mason_landing::batch::AsmProgress| {
            d.landing
                .lock()
                .forming
                .insert(batch_id, (a.words(), now_ms()));
            // The merging step's figure and line (#2658): reporting only.
            let (done, total, detail) = crate::batch_progress::merging_note(
                a,
                &member_ids,
                mason_landing::batch::resolver_deadline().as_secs() / 60,
            );
            crate::batch_progress::set_note(
                batch_id,
                StepId::Merging.id(),
                &detail,
                Some((done, total, "members", false)),
            );
        };
        let lock = d.repo_lock(self.pid);
        let log_dir = d
            .cfg
            .task_dir(0)
            .parent()
            .map_or_else(|| PathBuf::from("."), Path::to_path_buf)
            .join("batches")
            .join(batch_id.to_string());
        // The base the batch is pushed onto, read just before the push (decision 1401).
        let onto = Mutex::new(String::new());
        let point = |s: &str| {
            if s == "batch_before_promote" {
                if let Ok(tip) = git::rev_parse(&p.path, &batch.base_ref()) {
                    *onto.lock().unwrap_or_else(|e| e.into_inner()) = tip;
                }
                // The push itself, whether or not the base moved (#2658): reporting only.
                let mut now = crate::batch_progress::promote_of(batch_id)
                    .unwrap_or_else(|| chase_start(crate::daemon::now_ms()));
                now.step = "pushing".into();
                now.at_ms = crate::daemon::now_ms();
                crate::batch_progress::set_promote(batch_id, now);
                self.note(StepId::Promoting, "pushing", None);
                // The commit pushed is the verified head itself: a fast-forward (R9).
                if let Ok(head) = git::rev_parse(&int_wt, "HEAD") {
                    self.post_landing_statuses(&head, true);
                }
            }
            self.point(s)
        };
        crate::contentscan::note_allowed(
            &crate::contentscan::Source::new(&d.cfg.config_dir, &p.id).rules(),
            &p.path,
            &p.base_ref(),
            tasks.iter().map(|(t, b)| (t.0, b.as_str())),
            &log_dir,
        );

        let mut active: Vec<BatchTask> = tasks
            .iter()
            .map(|(t, b)| BatchTask {
                id: t.0,
                branch: b.clone(),
                head: self
                    .waits
                    .iter()
                    .find(|w| w.task == *t)
                    .map_or_else(|| b.clone(), |w| w.head.clone()),
                removes: removals_in(&d.task_dir(*t)),
            })
            .collect();
        let mut parked: Vec<Parked> = vec![];
        // Tasks parked by a lint blame not yet proved by the next round, and the error
        // signature that blame answered (#2821).
        let mut provisional: Vec<BatchTask> = vec![];
        let mut provisional_sig = String::new();
        // Tasks a blame was disproved for: no later lint blame by file names them again.
        let mut cleared: HashSet<u64> = HashSet::new();
        // The head each task had when the union was last sent to verification.
        let mut tested: HashMap<u64, String>;
        // Tasks that conflict only with batch-mates: they stay in landing and wait for
        // the next batch (decision 0162).
        let mut deferred: Vec<u64> = vec![];
        // The members held back (deferred or sent back) with their files and mates, kept with
        // the reopen record so a reopened batch reports them again (#2616).
        let mut held_back: Vec<mason_store::HeldBackRow> = reopen
            .as_ref()
            .map(|o| o.held_back.clone())
            .unwrap_or_default();
        // Why a task was deferred, for its progress line once the batch ends (#2611).
        let mut deferred_why: HashMap<u64, String> = HashMap::new();
        // Set when the base kept moving under the batch: contention, not a fault of the change.
        let mut base_busy: Option<String> = None;
        let mut keep_now: Vec<u64> = vec![];
        // A parked task goes back to development at once, not when the batch ends: a
        // batch may wait hours for a review it needs.
        let mut delivered: HashSet<u64> = HashSet::new();
        let mut landed: Vec<u64> = vec![];
        // A batch reopened in a later round starts that round again, so its hosts and node
        // jobs (named by round) are found (#2089).
        let mut rounds = reopen
            .as_ref()
            .map_or(0, |o| o.round.saturating_sub(1) as usize);
        let mut limit = self.cfg.max_fold as usize + ids.len() + 3;
        // Whether this batch has gone red on the real base: the speculative window hears it once.
        let mut went_red = false;
        let mut note = String::new();
        let mut split_note = String::new();
        let mut fix_notes = Vec::new();
        let mut landed_fix = None;
        let mut fix_attempts = 0;
        // What a resolver edited outside its conflict (task 2393) stays in the closing note.
        let mut outside_note = String::new();
        // A gate refused the fix-forward: nothing more is run to find the cause.
        let mut hunt_over: Option<String> = None;
        // What the round that split a red batch leaves for the next one (#2262).
        let mut carry: Option<SplitCarry> = None;
        // What the last such round's re-check ran, or why it ran the whole pick, for the note.
        let mut recheck_note = String::new();
        // What the base check before the cause hunt read (#3568).
        let mut base_note = String::new();
        // Tasks that landed ahead of the rest of a red batch (#1396), and what to say of them.
        let mut early_ids: Vec<u64> = vec![];
        let mut early_commits: Vec<String> = vec![];
        let mut early_note = String::new();
        // What assembling had to say (a recreated integration worktree), kept for the final note.
        let mut assemble_note = String::new();
        let mut commit = String::new();
        let force = self.kind == "force";
        // How long to wait before assembling again when the remote cannot be fetched.
        let mut fetch_wait = Duration::from_secs(1);
        // A reopened batch remembers what it had landed and parked before the restart (#3898):
        // those are never merged, landed, reported or sent back again.
        if let Some(o) = reopen
            .as_ref()
            .filter(|o| !o.landed.is_empty() || !o.parked.is_empty())
        {
            let prior = o
                .note
                .trim_end_matches("; the rest is still being searched");
            let again = "reopened after a restart";
            *self.prior_note.lock().unwrap_or_else(|e| e.into_inner()) =
                Some(if prior.is_empty() {
                    again.to_string()
                } else {
                    format!("{prior}; {again}")
                });
            for t in &o.parked {
                delivered.insert(*t);
                parked.push(Parked {
                    task: *t,
                    reason: "parked before a restart".into(),
                    feedback: String::new(),
                    conflict: false,
                });
            }
            limit += o.landed.len() + o.parked.len();
            if !o.landed.is_empty() {
                landed.clone_from(&o.landed);
                early_ids.clone_from(&o.landed);
                went_red = true;
                // The landed commit: the row's head if it is on the base, else the base's tip.
                let tip = git::rev_parse(&p.path, &p.base_ref()).unwrap_or_default();
                commit = if !o.head.is_empty() && git::is_ancestor(&p.path, &o.head, &tip) {
                    o.head.clone()
                } else {
                    tip
                };
                started_tip = if o.onto.is_empty() {
                    o.base.clone()
                } else {
                    o.onto.clone()
                };
            }
        }

        // An update is waiting to take over and the batch is between runs: it stops here,
        // its results kept, and its tasks wait in the queue to land again (s705).
        macro_rules! yield_batch {
            ($l:lifetime) => {{
                // A member's run ended (canceled, retried) and nothing else stops the batch: its
                // running checks were stopped at once; drop the member and verify the rest again
                // on the same base, in this batch.
                if self.departed()
                    && self.link.abandoned().is_none()
                    && !self.forced_other()
                    && !d.is_shutting_down()
                    && !d.landing.holds_batch_work(self.pid)
                {
                    let gone: Vec<String> = active
                        .iter()
                        .filter(|t| self.left(t.id))
                        .map(|t| format!("#{}", t.id))
                        .collect();
                    self.drop_left(&active);
                    active.retain(|t| !self.left(t.id));
                    self.yielded
                        .store(false, std::sync::atomic::Ordering::SeqCst);
                    if !gone.is_empty() {
                        note = format!(
                            "{} left the batch: retried or canceled; its runs were stopped and the rest verify again",
                            gone.join(", ")
                        );
                        self.say(&format!("batch #{batch_id}: {note}"));
                    }
                    if active.is_empty() {
                        break $l Ok(());
                    }
                    continue $l;
                }
                for t in &active {
                    if !deferred.contains(&t.id) {
                        deferred.push(t.id);
                    }
                }
                if let Some(why) = self.link.abandoned() {
                    note = format!("abandoned by the owner: {why}");
                    self.say(&format!(
                        "waiting to land again (batch #{batch_id} abandoned by the owner)"
                    ));
                } else if !self.land_now_split().is_empty() {
                    // Land now on one member: it keeps its mark and lands alone (its suites
                    // become its own debts); the rest are verified again without it.
                    keep_now.extend(self.land_now_split().iter().map(|t| t.0));
                    note = "Land now on a member by the owner: the batch stopped and its tasks are queued again; that task lands alone, the rest are verified in a smaller batch".to_string();
                    self.say(&format!(
                        "waiting to land again (batch #{batch_id} stopped: Land now on a member)"
                    ));
                } else if self.forced() {
                    note = "a member was forced by the owner: the batch stopped and its tasks are queued again; the forced one lands alone".to_string();
                    self.say(&format!(
                        "waiting to land again (batch #{batch_id} stopped: a member was forced)"
                    ));
                } else {
                    note = "stopped for an update; its run results are kept for the next batch over the same base and task heads".to_string();
                    self.say(&format!(
                        "waiting to land again (batch #{batch_id} stopped for an update; its results are kept)"
                    ));
                }
                break $l Ok(());
            }};
        }
        // The typed kind of a failure that is not a plain landing service failure (#2921).
        let mut typed_fail: Option<bool> = None; // Some(true): base red, Some(false): tampered
        let outcome: Result<(), String> = 'outer: loop {
            if d.is_shutting_down() {
                return;
            }
            // A task blamed for a compile error waits a round: if the same error comes back it
            // was not the cause and returns to the batch (#2821).
            for pk in parked
                .iter()
                .filter(|x| !provisional.iter().any(|t| t.id == x.task))
                .filter(|x| delivered.insert(x.task))
            {
                deliver(d, TaskId(pk.task), pk.verdict());
            }
            self.hunt.pause();
            *self.rejudge.lock().unwrap_or_else(|e| e.into_inner()) = None;
            rounds += 1;
            let _ = self.d.store.set_batch_round(batch_id, rounds as u64);
            if rounds == 1 {
                crate::batch_progress::start_rounds(batch_id);
            }
            crate::batch_progress::set_round_limit(batch_id, limit as u32);
            self.step_round
                .store(rounds as u64, std::sync::atomic::Ordering::SeqCst);
            self.stopped
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clear();
            if rounds > limit {
                break Err(format!("gave up after {rounds} rounds: the base kept moving or the batch kept changing"));
            }
            // A member whose run ended (retried, canceled) leaves the batch: neither landed
            // nor parked. The union then differs from what the last run tested, and the
            // round verifies it again.
            let gone: Vec<String> = active
                .iter()
                .filter(|t| self.left(t.id))
                .map(|t| format!("#{}", t.id))
                .collect();
            if !gone.is_empty() {
                self.drop_left(&active);
                active.retain(|t| !self.left(t.id));
                note = format!("{} left the batch: retried or canceled", gone.join(", "));
                self.say(&format!("batch #{batch_id}: {note}"));
                if active.is_empty() {
                    break Ok(());
                }
            }
            // MASON's own repository: the head the self-guard approved is the one merged. A
            // branch that moved since the task joined the queue is not merged; its step ends red
            // and the task is gated again at its new head (#2381).
            if crate::selfguard::is_self(self.project()) {
                let p = self.project();
                let moved: Vec<(u64, String)> = active
                    .iter()
                    .filter_map(|t| {
                        let now = git::rev_parse(&p.path, &t.branch).ok();
                        (now.as_deref() != Some(t.head.as_str())).then(|| (t.id, t.head.clone()))
                    })
                    .collect();
                if !moved.is_empty() {
                    for (id, head) in &moved {
                        parked.push(Parked {
                            task: *id,
                            reason: moved_after_gate(head),
                            feedback: format!(
                                "{} Submit it again; it will be gated again at its new head.",
                                moved_after_gate(head)
                            ),
                            conflict: false,
                        });
                    }
                    active.retain(|t| !moved.iter().any(|(id, _)| *id == t.id));
                    if active.is_empty() {
                        break Ok(());
                    }
                }
            }
            if rounds > 1 && self.yield_now() {
                yield_batch!('outer);
            }
            // The network stopped a re-verification: there is no point in going round again.
            if let Some(why) = self.offline_why() {
                break Err(why);
            }
            // -- assemble
            // The tree about to be replaced no longer counts for whatever is stacked on it.
            self.link.set_tip(Tip::Assembling);
            self.set_stack(None);
            let stack = self.stack_target();
            self.step(StepId::Merging);
            // A reopened batch finds the tree it verified where it left it; a different one, or
            // none, means what is running is not for this tree: it starts over in a new round.
            let mut resumed = false;
            let asm = match reopen.take() {
                Some(o) if rounds == o.round.max(1) as usize => {
                    // A stacked batch's tree holds its parent's commits, which may not exist now:
                    // it is assembled again. A promoting one finishes only on a fast-forward of
                    // the base that does not hold its head yet (#3346).
                    let promotable = !o.promoting || {
                        let tip = git::rev_parse(&p.path, &batch.base_ref()).unwrap_or_default();
                        crate::reopen::promote_plan(
                            !tip.is_empty() && git::is_ancestor(&p.path, &tip, &o.head),
                            !tip.is_empty() && git::is_ancestor(&p.path, &o.head, &tip),
                        ) == crate::reopen::PromotePlan::Finish
                    };
                    let there = !o.tree_stale
                        && o.stacked_on.is_none()
                        && stack.is_none()
                        && promotable
                        && git::rev_parse(&int_wt, "HEAD").ok().as_deref() == Some(&o.head)
                        && git::rev_parse(&p.path, &int_branch).ok().as_deref() == Some(&o.head)
                        && active.len() == o.tasks.len();
                    if there {
                        resumed = true;
                        d.landing.lock().green_reuse.insert(batch_id);
                        Ok(Assembled {
                            base_tip: o.base.clone(),
                            head: o.head.clone(),
                            merged: active.iter().map(|t| t.id).collect(),
                            ..Default::default()
                        })
                    } else {
                        d.stop_hosts(&format!("b{batch_id}-r{}", o.round.max(1)));
                        let _ = d.store.append_batch_note(
                            batch_id,
                            if o.tree_stale {
                                "members landed or left it before the restart; the rest are \
                                 assembled again"
                            } else if o.stacked_on.is_some() {
                                "it was stacked on another batch; its tree is assembled again"
                            } else if o.promoting {
                                "it was promoting and its head is no longer a fast-forward of the \
                                 base, or its tree was not where it was left; verifying again"
                            } else {
                                "its verified tree was not where it was left; verifying again"
                            },
                        );
                        rounds += 1;
                        limit += 1;
                        let _ = self.d.store.set_batch_round(batch_id, rounds as u64);
                        self.step_round
                            .store(rounds as u64, std::sync::atomic::Ordering::SeqCst);
                        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
                        batch.assemble_on(stack.as_ref().map(|s| s.sha.as_str()), &active, &point)
                    }
                }
                _ => {
                    let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
                    let opts = mason_landing::batch::AssembleOpts {
                        progress: Some(&forming_progress),
                        parallel: self.cfg.resolve_parallel,
                    };
                    let r = batch.assemble_with(
                        stack.as_ref().map(|s| s.sha.as_str()),
                        &active,
                        &point,
                        opts,
                    );
                    d.landing.lock().forming.remove(&batch_id);
                    r
                }
            };
            let mut asm = match asm {
                Ok(a) => {
                    crate::conflictagent::record_batch_runs(&d.cfg.data_dir, batch_id, &a.runs);
                    for n in &a.notes {
                        let _ = d.store.append_batch_note(batch_id, n);
                        if !assemble_note.contains(n.as_str()) {
                            assemble_note = n.clone();
                        }
                    }
                    a
                }
                // A fetch that fails decides nothing (decision 0105): the batch waits for the
                // remote and assembles again, and its tasks stay in landing meanwhile. Waiting
                // is not a round.
                Err(e) if e.args.first().map(String::as_str) == Some("fetch") => {
                    tracing::warn!(
                        batch = batch_id,
                        "landing waits for the remote: {e}; trying again in {} s",
                        fetch_wait.as_secs()
                    );
                    rounds -= 1;
                    self.step_round
                        .store(rounds as u64, std::sync::atomic::Ordering::SeqCst);
                    self.step(StepId::Forming);
                    if crate::net::is_network(&e.to_string()) {
                        d.net.note(now_ms(), 0);
                    }
                    if d.wait_for_shutdown(fetch_wait) {
                        return;
                    }
                    fetch_wait = (fetch_wait * 2).min(Duration::from_secs(30));
                    continue 'outer;
                }
                Err(e) => break Err(format!("could not assemble the batch: {e}")),
            };
            // A task that does not merge cleanly onto an unlanded tree may do so onto the base,
            // and nothing is sent back for a conflict with commits that may never land: wait
            // for the batch ahead and build on the base.
            if let Some(s) = &stack {
                if asm.merged.len() != active.len() {
                    // Its task conflicts with batch #N's tree; it rebuilds on develop after #N
                    // lands. The wait is the batch ahead's time, not a hung merge (#3231); the
                    // next pass sets Merging again.
                    self.say(&format!(
                        "its task conflicts with batch #{}'s tree; it rebuilds on develop after that batch lands",
                        s.ahead.batch.load(std::sync::atomic::Ordering::SeqCst)
                    ));
                    self.step(StepId::WaitingAhead);
                    self.wait_for_ahead(s);
                    self.link.set_ahead(None);
                    limit += 1;
                    continue 'outer;
                }
            }
            self.set_stack(stack.clone());
            // The integration worktree is MASON's own checkout: it gets the definition's
            // worktree setup (s312) after every assembly, as a task's worktree did. A setup
            // that fails is logged, not fatal: landing went without it before.
            if !resumed {
                if let Err(e) = crate::jobs::setup_checkout(&def, &int_wt) {
                    tracing::warn!(batch = batch_id, "{e}");
                }
            }
            for t in &asm.already {
                landed.push(*t);
            }
            for e in &asm.ejected {
                note_held_back(&mut held_back, e.id, "ejected", &e.files, &[]);
                parked.push(Parked {
                    task: e.id,
                    reason: format!("conflicts with the rest of its batch in {}", e.files),
                    feedback: format!(
                        "Your change conflicts with other changes landing at the same time (batch #{batch_id}) in: {}. Bring in the latest base branch and resolve it.{}",
                        e.files,
                        if e.base_changes.is_empty() {
                            String::new()
                        } else {
                            format!(
                                "\n\nThe base changed these files since you branched:\n{}",
                                e.base_changes
                            )
                        }
                    ),
                    conflict: true,
                });
            }
            for df in &asm.deferred {
                let mates = df
                    .with
                    .iter()
                    .map(|m| format!("#{m}"))
                    .collect::<Vec<_>>()
                    .join(", ");
                // Deferral is bounded: past `max_deferrals` in a row the task goes back to
                // development with the files and mates, as an ejected member does (#2783).
                let times = {
                    let mut g = d.landing.lock();
                    let n = g.deferrals.entry(TaskId(df.id)).or_default();
                    *n += 1;
                    *n
                };
                if times > self.cfg.max_deferrals {
                    d.landing.lock().deferrals.remove(&TaskId(df.id));
                    note_held_back(&mut held_back, df.id, "ejected", &df.files, &df.with);
                    parked.push(Parked {
                        task: df.id,
                        reason: format!(
                            "deferred from {} batches in a row: conflicts with {mates} in {}",
                            times - 1,
                            df.files.trim().replace('\n', ", ")
                        ),
                        feedback: format!(
                            "Your change was held back from {} batches in a row because it conflicts with other changes landing at the same time ({mates}) in: {}. Bring in the latest base branch and resolve it.",
                            times - 1,
                            df.files.trim().replace('\n', ", ")
                        ),
                        conflict: true,
                    });
                    continue;
                }
                if !deferred.contains(&df.id) {
                    deferred.push(df.id);
                }
                note_held_back(&mut held_back, df.id, "deferred", &df.files, &df.with);
                deferred_why.insert(df.id, format!("conflicts with {mates} in {}", df.files));
                if let Some(w) = self.waits.iter().find(|w| w.task.0 == df.id) {
                    self.d.progress_report(w.run, |p, now| {
                        p.set_message(
                            &format!(
                                "waits: conflicts with {mates} in batch #{batch_id} ({})",
                                df.files
                            ),
                            now,
                        )
                    });
                }
            }
            for u in &asm.unkept {
                parked.push(Parked {
                    task: u.id,
                    reason: audit::reason(&u.lines),
                    feedback: audit::feedback(&u.lines),
                    conflict: false,
                });
            }
            for pk in parked
                .iter()
                .filter(|x| !provisional.iter().any(|t| t.id == x.task))
                .filter(|x| delivered.insert(x.task))
            {
                deliver(d, TaskId(pk.task), pk.verdict());
            }
            for h in &asm.held {
                if delivered.insert(h.id) {
                    d.landing().raise(
                        self.pid,
                        &format!("self-hold:{}", h.id),
                        "needs_you",
                        &format!(
                            "Task #{} resolved a merge conflict in a way that waits for your approval: {}. Approve with `mason task approve {}`.",
                            h.id, h.text, h.id
                        ),
                    );
                    deliver(d, TaskId(h.id), Verdict::Held);
                }
            }
            active.retain(|t| asm.merged.contains(&t.id));
            if !asm.resolved.is_empty() {
                note = format!("conflicts in tasks {:?} were resolved", asm.resolved);
                let order: Vec<u64> = active.iter().map(|t| t.id).collect();
                mark_apart(d, self.pid, &order, &asm.resolved);
            }
            for o in &asm.outside {
                let n = format!(
                    "task #{}: resolver edited files outside the conflict: {}",
                    o.id, o.what
                );
                note.push_str(&format!("{}{n}", if note.is_empty() { "" } else { "; " }));
                outside_note.push_str(&format!(
                    "{}{n}",
                    if outside_note.is_empty() { "" } else { "; " }
                ));
            }
            self.record(
                batch_id, "merged", &landed, &parked, &note, &asm.head, false,
            );
            if active.is_empty() {
                break Ok(());
            }
            // The assembled batch must keep an append-only file's base lines too (task 2373).
            if !self.cfg.append_only.is_empty() {
                if let Ok(Some((path, what))) =
                    append_only_violation(&p.path, &self.cfg.append_only, &asm.base_tip, &asm.head)
                {
                    for t in &active {
                        parked.push(Parked {
                            task: t.id,
                            reason: format!(
                                "the batch rewrites the append-only file {path}: {what}"
                            ),
                            feedback: append_only_feedback(&path, &what),
                            conflict: false,
                        });
                    }
                    for pk in parked.iter().filter(|x| delivered.insert(x.task)) {
                        deliver(d, TaskId(pk.task), pk.verdict());
                    }
                    active.clear();
                    break Ok(());
                }
            }

            // The merged definition must validate before any suite runs (task 3099): each
            // branch parsed alone, and the merge may not. Skipped only for the owner's force.
            if !force {
                let members: Vec<(u64, String)> =
                    active.iter().map(|t| (t.id, t.head.clone())).collect();
                if let Some(r) =
                    crate::defcheck::check_batch(d, &p, &int_wt, &asm.base_tip, &members)
                {
                    self.say(&format!("batch #{batch_id}: {}", r.reason));
                    for id in &r.blamed {
                        parked.push(Parked {
                            task: *id,
                            reason: r.reason.clone(),
                            feedback: r.feedback.clone(),
                            conflict: false,
                        });
                    }
                    active.retain(|t| !r.blamed.contains(&t.id));
                    note = r.reason;
                    continue 'outer;
                }
            }

            // Every task in the batch had its test step skipped by the owner: when the base
            // moves, the batch is rebuilt but not re-tested (s429). Its tests were never run
            // for it, so the re-test was the only full run, and it held the queue for half
            // an hour each time anyone pushed to the base during a backlog.
            let tests_skipped = def
                .steps
                .iter()
                .find(|s| s.kind == mason_definition::StepType::Test)
                .is_some_and(|st| {
                    !active.is_empty()
                        && active.iter().all(|t| {
                            crate::suites::skip_for(&self.d, TaskId(t.id), "", &st.name).is_some()
                        })
                });
            // Every task in the batch was made immune to testing by the owner (a fast track:
            // its testing happens later, as its debt says). No test of any tier runs for the
            // batch; the lint tier and the build floor still do, so what lands builds.
            let all_immune = !active.is_empty()
                && active
                    .iter()
                    .all(|t| crate::suites::immune(&self.d, TaskId(t.id)).is_some());
            // The same batches get the fast unit tier after the build floor (s509), in this
            // verification and in every rerun of it; an immune batch does not.
            self.fast_tier.store(
                tests_skipped && !all_immune,
                std::sync::atomic::Ordering::SeqCst,
            );

            tested = active.iter().map(|t| (t.id, t.head.clone())).collect();
            // -- verify the union once
            let mut suites = if force {
                vec![]
            } else {
                self.suites_for(&def, &batch, &asm)
            };
            // Every batch runs the regression set, a testing pause's too (decisions 2756, 3472),
            // ahead of the long suites so a Land now meanwhile keeps its result, unless every task is at testing level `none` (lint and build only).
            let regression = crate::suites::REGRESSION_SUITE.to_string();
            if !force
                && def.testing.suite(&regression).is_some()
                && !suites.contains(&regression)
                && !self.all_level_none(&int_wt, &asm.base_tip)
            {
                suites.insert(0, regression);
            }
            let definition_impact = self.definition_impact(
                &int_wt,
                definition_selection::paths_between(&int_wt, &asm.base_tip, &asm.head),
                &asm.base_tip,
                &asm.head,
            );
            if let Some(why) = definition_impact.note() {
                let mut notes = self.sub_notes.lock().unwrap_or_else(|e| e.into_inner());
                if !notes.contains(&why) {
                    notes.push(why);
                }
            }
            if all_immune {
                if let Some(why) = crate::suites::fast_track_note(&def, &suites) {
                    let mut notes = self.sub_notes.lock().unwrap_or_else(|e| e.into_inner());
                    if !notes.contains(&why) {
                        notes.push(why);
                    }
                }
            }
            self.plan_steps(&suites);
            self.record(
                batch_id,
                "verifying",
                &landed,
                &parked,
                &note,
                &asm.head,
                false,
            );
            // What a restarted daemon needs to reopen this batch (#2033, #2089): kept, for every
            // round, only for a batch that is not stacked on another.
            if !force {
                let heads = crate::reopen::format_heads(
                    &active
                        .iter()
                        .map(|t| (t.id, t.head.clone()))
                        .collect::<Vec<_>>(),
                );
                // A stacked batch names its parent (#3346): after a restart it is assembled again,
                // not resumed, because its tree holds the parent's commits.
                let heads = match &stack {
                    Some(s) => crate::reopen::format_stacked(
                        s.ahead.batch.load(std::sync::atomic::Ordering::SeqCst),
                        &heads,
                    ),
                    None => heads,
                };
                let _ = d.store.put_batch_resume(
                    batch_id,
                    &p.id,
                    &heads,
                    &asm.base_tip,
                    self.slot as u64,
                    now_ms(),
                );
                let _ = d.store.put_batch_held_back(batch_id, &held_back);
            } else {
                // Say why there is nothing to resume, so a restart's note is exact (#2791).
                let _ = d.store.put_batch_resume(
                    batch_id,
                    &p.id,
                    &format!("{}forced", crate::reopen::SKIPPED),
                    &asm.base_tip,
                    self.slot as u64,
                    now_ms(),
                );
            }
            self.ev.real_ci_red
                .store(false, std::sync::atomic::Ordering::SeqCst);
            self.ev.floor_red
                .store(false, std::sync::atomic::Ordering::SeqCst);
            let run_key = mason_store::batch_run_key(
                &active
                    .iter()
                    .map(|t| (t.id, t.head.clone()))
                    .collect::<Vec<_>>(),
            );
            // The batches behind may build on this tree from here on; a forced one is never
            // verified, so nothing is built on it.
            if !force {
                self.link.set_tip(Tip::Verifying(asm.head.clone()));
                d.landing.wake();
            }
            if let Some(s) = &stack {
                let n = s.ahead.batch.load(std::sync::atomic::Ordering::SeqCst);
                self.say(&format!(
                    "batch #{batch_id}: running suites on top of batch #{n}"
                ));
            }
            // A round after a split that only parked tasks re-checks what removing them could
            // change (#2262); any other round verifies the union's whole pick.
            let plan = match carry
                .take()
                .map(|c| self.plan_split_delta(c, &def, &suites, &int_wt, &asm, &active))
            {
                Some(Ok(pl)) => {
                    recheck_note = pl.summary.clone();
                    Some(pl)
                }
                Some(Err(why)) => {
                    recheck_note =
                        format!("the re-check after the split ran the whole pick: {why}");
                    None
                }
                None => None,
            };
            if !recheck_note.is_empty() {
                self.say(&format!("batch #{batch_id}: {recheck_note}"));
            }
            let mut vr = match &plan {
                Some(pl) => self.verify_split_delta(
                    &def,
                    &suites,
                    &int_wt,
                    &asm.base_tip,
                    &log_dir,
                    &format!("b{batch_id}-r{rounds}"),
                    &run_key,
                    pl,
                ),
                None => self.verify_kept(
                    &def,
                    &suites,
                    &int_wt,
                    &asm.base_tip,
                    &log_dir,
                    &format!("b{batch_id}-r{rounds}"),
                    &run_key,
                    &format!(
                        "full|{}|fast={}|narrow={}",
                        suites.join(","),
                        self.fast_tier.load(std::sync::atomic::Ordering::SeqCst),
                        self.narrow_tag()
                    ),
                ),
            };
            red_tests::record(&d.store, batch_id, &vr.test_report, TestRun::Round);
            *self
                .windows_clean_at
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = vr
                .green
                .then(|| vr.passed.contains_key("windows-check"))
                .filter(|ran| *ran)
                .and_then(|_| git::rev_parse(&int_wt, "HEAD").ok());
            if d.is_shutting_down() {
                return;
            }
            if self.forced() || self.yielded.load(std::sync::atomic::Ordering::SeqCst) {
                self.yielded
                    .store(true, std::sync::atomic::Ordering::SeqCst);
                yield_batch!('outer);
            }
            // The reopened batch's first verification is over: nothing after it reuses a green.
            d.landing.lock().green_reuse.remove(&batch_id);
            if !force {
                vr.notes.extend(self.clients_not_selected(&suites));
            }
            *self.ci_red_first.lock().unwrap_or_else(|e| e.into_inner()) = if vr.green {
                vec![]
            } else {
                self.ev.ci_red_jobs
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone()
            };
            if !vr.green
                && d.landing
                    .lock()
                    .searching
                    .insert(Arc::as_ptr(&self.link) as usize)
            {
                // Red: the batch leaves the line while it is searched, so the next one forms.
                d.landing.wake();
            }
            // -- a stacked batch's result waits for the batch ahead
            if let Some(s) = &stack {
                if !vr.green {
                    // Nothing more is built on a red tree, whoever turns out to be at fault.
                    self.link
                        .failed
                        .store(true, std::sync::atomic::Ordering::SeqCst);
                }
                self.step(StepId::WaitingAhead);
                if !self.wait_for_ahead(s) {
                    // Thrown away, whatever it said: rebuild on the last good tree. That is
                    // not one of the batch's own rounds.
                    let _ = self.take_service_error();
                    self.offline
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .take();
                    // The red may have been the batch ahead's.
                    self.link
                        .failed
                        .store(false, std::sync::atomic::Ordering::SeqCst);
                    let n = s.ahead.batch.load(std::sync::atomic::Ordering::SeqCst);
                    note = format!(
                        "rebuilt: batch #{n} ahead did not land the tree this one was built on"
                    );
                    self.say(&format!("batch #{batch_id}: {note}"));
                    if s.ahead.failed() || matches!(s.ahead.tip(), Tip::Done(None)) {
                        self.link.set_ahead(s.ahead.ahead());
                    }
                    limit += 1;
                    continue 'outer;
                }
                // The base holds what this tree was built on: its result counts, and the
                // batch goes on as any other.
                self.set_stack(None);
                self.link.set_ahead(None);
            }
            if let Some(e) = self.take_service_error() {
                break Err(e);
            }
            let mut round_fix = None;
            let raise_base = |why: &str, vr: &crate::suites::OverRun, members: &[BatchTask]| {
                BaseReading {
                    tested: &asm.base_tip,
                    why,
                    vr,
                    batch_id,
                    log_dir: &log_dir,
                    members,
                }
                .record(d, self.pid)
            };
            let mut base_excused = false;
            // Triage before the batch is called red (#3554): a failing test that passes when
            // rerun alone was flaky, and one in the known-red ledger is red at the base too.
            // Neither holds the queue in "finding the cause". A red that reproduced and is not in
            // the ledger is run at the base first (#3568); only one not red there the same way
            // does. A pass alone is confirmed as the ladder's `rerun-failed` confirms it
            // (decision 2625), and that rung is then not run again.
            let mut triaged = false;
            if !vr.green
                && !force
                && !self.ev.floor_red.load(std::sync::atomic::Ordering::SeqCst)
                && !self.ev.real_ci_red.load(std::sync::atomic::Ordering::SeqCst)
                && !self.ci_infra_now()
                && vr.timed_out.is_empty()
                && vr.unfinished.is_empty()
                && !not_run_only(&vr.failing)
                && !vr.failed.iter().any(|s| definition_impact.whole(s))
                && crate::suites::can_run_alone(&def, &vr.failed, &vr.failing)
            {
                triaged = true;
                let n: usize = vr.failing.values().map(Vec::len).sum();
                self.say(&format!(
                    "batch #{batch_id} is red: triage reruns the {n} failing test(s) alone"
                ));
                let r1 = self.run_alone(
                    &def,
                    &vr.failing,
                    &int_wt,
                    &log_dir,
                    &format!("b{batch_id}-r{rounds}tr"),
                    false,
                    true,
                );
                red_tests::record(&d.store, batch_id, &r1.test_report, TestRun::Rerun);
                if let Some(e) = self.take_service_error() {
                    break Err(e);
                }
                // A rerun that could not say (a build failure, no names) triages nothing.
                if r1.green || r1.failing.values().any(|t| !t.is_empty()) {
                    let still = landing_triage::still_red(&vr.failing, &r1.failed, &r1.failing);
                    // How each failed, as the rerun read it; the first run's where it did not say.
                    let mut errors = landing_triage::Errors::new();
                    for red in r1.test_report.reds.iter().chain(&vr.test_report.reds) {
                        let seen = errors.entry(red.suite.clone()).or_default();
                        if seen.iter().all(|(n, _)| *n != red.name) {
                            seen.push((red.name.clone(), red.first_failure_line.clone()));
                        }
                    }
                    let members: Vec<u64> = active.iter().map(|a| a.id).collect();
                    let mut t =
                        landing_triage::triage(d, &members, &vr.failing, &still, &errors);
                    let mut unexplained = landing_base_first::unexplained(&t.real, &still);
                    // What a member was filed to fix is the batch's, whatever the base
                    // says: it is not run there, or it would be ledgered and excused (s3748).
                    unexplained.retain(|suite, tests| {
                        let own = crate::autoquarantine::fixed_by(
                            &d.store,
                            suite,
                            &members,
                            now_ms(),
                        );
                        tests.retain(|t| !own.contains(t));
                        !tests.is_empty()
                    });
                    if !unexplained.is_empty() {
                        let found = self.base_first(
                            &def,
                            &unexplained,
                            &errors,
                            &members,
                            &int_wt,
                            &int_branch,
                            &asm,
                            &log_dir,
                            batch_id,
                            rounds,
                        );
                        if let Some(e) = self.take_service_error() {
                            break Err(e);
                        }
                        if let Some(found) = found {
                            t.excuse(&found.excused);
                            base_note = found.note();
                            self.say(&format!("batch #{batch_id}: {base_note}"));
                        }
                    }
                    let mut confirmed = None;
                    if !t.batch_red() && t.flaky_count() > 0 {
                        let rerun: Vec<String> = vr.failed.iter().cloned().collect();
                        let (r2, line) = self.confirm_rerun(
                            &def,
                            &vr,
                            &rerun,
                            true,
                            &int_wt,
                            &asm.base_tip,
                            &log_dir,
                            &format!("b{batch_id}-r{rounds}"),
                            &run_key,
                        );
                        red_tests::record(&d.store, batch_id, &r2.test_report, TestRun::Rerun);
                        if let Some(e) = self.take_service_error() {
                            break Err(e);
                        }
                        if r2.green {
                            confirmed = Some(line);
                        } else {
                            // Green alone, red with its binary: not a flake, a red to search.
                            t.unconfirmed();
                            // The red to search is the first run's, which was no red floor.
                            self.ev
                                .floor_red
                                .store(false, std::sync::atomic::Ordering::SeqCst);
                            if self.ev.real_ci_red.load(std::sync::atomic::Ordering::SeqCst) {
                                vr.notes.extend(r2.notes.clone());
                            }
                        }
                    }
                    self.say(&format!("batch #{batch_id}: {}", t.note()));
                    // Only a test the rerun saw pass is filed: one that a stopped suite never
                    // ran is no flake.
                    let seen = t.flaky_seen(&r1.test_report.passes);
                    if let Some(first) = active.first().filter(|_| !seen.is_empty()) {
                        for (suite, test, task) in
                            landing_triage::file_flaky(d, self.pid, first.id, &seen)
                        {
                            self.say(&format!(
                                "batch #{batch_id}: {suite} {test} is flaky: {}",
                                task.map_or("no fix task could be filed".to_string(), |t| {
                                    format!("fix task #{}", t.0)
                                })
                            ));
                        }
                    }
                    // A suite that stops at its first failing binary did not run the rest, so
                    // its red vouches for nothing else (#2262).
                    let project_test = self.legacy_cmd(&def).map(|c| c.test);
                    let stopped_early = vr.failed.iter().any(|n| {
                        def.testing.suite(n).is_some_and(|s| {
                            crate::suites::stops_at_first_failure(s, project_test.as_deref())
                        })
                    });
                    if t.batch_red() {
                        vr.notes.push(t.note());
                        if !base_note.is_empty() {
                            vr.notes.push(base_note.clone());
                        }
                    } else if !t.clears(confirmed.is_some(), stopped_early) {
                        vr.notes.push(format!(
                            "{}; the suite stopped at its first failing binary, so the rest is unproven and the batch stays red",
                            t.note()
                        ));
                    } else {
                        let mut n = t.note();
                        if let Some(line) = &confirmed {
                            n.push_str(&format!("; {line}"));
                        }
                        for (suite, tests) in &t.at_base {
                            for (test, fix) in tests {
                                n.push_str(&format!(
                                    "; {suite} {test}: {}",
                                    fix.as_ref().map_or(
                                        "red at base (no fix is tracked)".to_string(),
                                        |f| format!("red at base (fix: {f})")
                                    )
                                ));
                            }
                        }
                        vr.notes.push(n.clone());
                        note = n;
                        vr.green = true;
                    }
                }
            }
            if !vr.green {
                self.link
                    .failed
                    .store(true, std::sync::atomic::Ordering::SeqCst);
                if !force && !went_red {
                    let batch = self.batch_id.load(std::sync::atomic::Ordering::SeqCst);
                    // Infrastructure and timeout reds proved nothing about the batch's size.
                    if self.ci_infra_now() || !vr.timed_out.is_empty() || !vr.unfinished.is_empty()
                    {
                        // not counted
                    } else {
                        let _ = d.store.set_batch_went_red(batch);
                    }
                    if self.cfg.speculate > 0 {
                        d.landing.note_outcome(self.pid, self.cfg.speculate, true);
                    }
                }
                went_red = true;
            }
            if vr.green && !vr.notes.is_empty() {
                note = vr.notes.join("; ");
            }
            // What splitting a red found stays in the closing note through later rounds.
            if !split_note.is_empty() && !note.contains(&split_note) {
                note = if note.is_empty() {
                    split_note.clone()
                } else {
                    format!("{split_note}; {note}")
                };
            }
            if !outside_note.is_empty() && !note.contains(&outside_note) {
                note = if note.is_empty() {
                    outside_note.clone()
                } else {
                    format!("{outside_note}; {note}")
                };
            }
            if !base_note.is_empty() && !note.contains(&base_note) {
                note = if note.is_empty() {
                    base_note.clone()
                } else {
                    format!("{note}; {base_note}")
                };
            }
            // And what the round after it re-checked (#2262).
            if !recheck_note.is_empty() && !note.contains(&recheck_note) {
                note = if note.is_empty() {
                    recheck_note.clone()
                } else {
                    format!("{note}; {recheck_note}")
                };
            }
            if !vr.green {
                self.hunt.start(d);
                self.step(StepId::FindingCause);
                self.point("batch_red");
                self.record(
                    batch_id,
                    "red",
                    &landed,
                    &parked,
                    &format!(
                        "{}{}{}",
                        vr.failed.iter().cloned().collect::<Vec<_>>().join(", "),
                        if vr.only_unfinished() {
                            format!(" ({TIMED_OUT_ONCE})")
                        } else {
                            String::new()
                        },
                        if base_note.is_empty() {
                            String::new()
                        } else {
                            format!("; {base_note}")
                        }
                    ),
                    &asm.head,
                    false,
                );
                // The red ladder.
                let mut resolved = false;
                // Judged above: from here a ledger write judges the red again (s3879).
                let early_before = early_ids.len();
                self.rejudge_start(
                    &def,
                    &vr,
                    active.iter().map(|t| t.id).collect(),
                    d.store.ledger_epoch(),
                );
                // What the ladder's blame has narrowed the red to, while it is not proven.
                let mut suspects: Option<Vec<u64>> = None;
                // The hunt is over with no proven culprit (#3555): the suspects go back with
                // the evidence, the batch ends, and the others land in the next one.
                macro_rules! end_hunt {
                    ($l:lifetime, $why:expr) => {{
                        let why: String = $why;
                        self.hunt.pause();
                        self.yielded
                            .store(false, std::sync::atomic::Ordering::SeqCst);
                        let mut mine: Vec<u64> = active
                            .iter()
                            .map(|t| t.id)
                            .filter(|t| suspects.as_ref().is_none_or(|s| s.contains(t)))
                            .collect();
                        if mine.is_empty() {
                            mine = active.iter().map(|t| t.id).collect();
                        }
                        let failing = vr
                            .failing
                            .iter()
                            .flat_map(|(s, t)| t.iter().map(move |t| format!("{s}: {t}")))
                            .collect::<Vec<_>>()
                            .join("\n");
                        let before = parked.len();
                        self.park(&mut parked, &mut active, &mine, batch_id, &vr);
                        for p in &mut parked[before..] {
                            p.reason.push_str(&format!("; {why}"));
                            p.feedback.push_str(&format!(
                                "\n\nWhy you were sent back: {why}. You were among the suspects.\n{failing}"
                            ));
                        }
                        let named = |ids: &[u64]| {
                            ids.iter()
                                .map(|t| format!("#{t}"))
                                .collect::<Vec<_>>()
                                .join(", ")
                        };
                        note = format!("{why}: {} sent back", named(&mine));
                        let rest: Vec<u64> = active.iter().map(|t| t.id).collect();
                        if !rest.is_empty() {
                            note = format!("{note}; {} land in the next batch", named(&rest));
                        }
                        for id in rest {
                            deferred.push(id);
                            deferred_why.insert(id, why.clone());
                        }
                        self.say(&format!("batch #{batch_id}: {note}"));
                        break $l Ok(());
                    }};
                }
                // What the ledger now holds is no longer the batch's: with nothing left it
                // lands on its verified tree, else the hunt goes on with the rest.
                macro_rules! rejudge {
                    ($o:lifetime, $l:lifetime) => {
                        if let Some((line, cleared, stopped_early)) = self.rejudge_red(&mut vr) {
                            self.say(&format!("batch #{batch_id}: {line}"));
                            base_note = if base_note.is_empty() {
                                line.clone()
                            } else {
                                format!("{base_note}; {line}")
                            };
                            if cleared {
                                // Part of it is unproven, or part of it has landed already:
                                // the union left is assembled and verified again.
                                if stopped_early || early_ids.len() > early_before {
                                    continue $o;
                                }
                                note = line;
                                vr.green = true;
                                base_excused = true;
                                resolved = true;
                                break $l;
                            }
                        }
                    };
                }
                macro_rules! capped {
                    ($l:lifetime) => {
                        if self.cap_hit() {
                            end_hunt!($l, cap_why(self.cfg.cause_cap));
                        }
                    };
                }
                // A red own test names its task: that one goes back, before any other rung
                // (decision 3472).
                let own = std::mem::take(
                    &mut *self.own_red.lock().unwrap_or_else(|e| e.into_inner()),
                );
                let blamed: Vec<u64> = active
                    .iter()
                    .map(|t| t.id)
                    .filter(|id| own.iter().any(|r| r.task == *id))
                    .collect();
                if !blamed.is_empty() {
                    let before = parked.len();
                    self.park(&mut parked, &mut active, &blamed, batch_id, &vr);
                    for p in parked.iter_mut().skip(before) {
                        for r in own.iter().filter(|r| r.task == p.task) {
                            let names = r.names.join(", ");
                            p.reason = format!(
                                "red in batch #{batch_id}: {}: its own test {names} failed",
                                r.suite
                            );
                            p.feedback = format!(
                                "Your change's own test {names} failed in landing (batch #{batch_id}, {}).\n{}",
                                r.suite, r.log
                            );
                        }
                    }
                    let n = format!(
                        "batch #{batch_id}: own tests failed for task(s) {}; only they go back",
                        blamed
                            .iter()
                            .map(|t| format!("#{t}"))
                            .collect::<Vec<_>>()
                            .join(", ")
                    );
                    self.say(&n);
                    provisional.clear();
                    note = n;
                    continue 'outer;
                }
                // A build that fails may be the base's own. A base that does not build makes
                // every batch red, and the ladder would blame the first task of each one in
                // turn: look at the base alone first. If it does not build, nobody is blamed,
                // nothing lands, and the owner is told.
                let floor = self.ev.floor_red.load(std::sync::atomic::Ordering::SeqCst);
                if floor {
                    let failed: Vec<String> = vr.failed.iter().cloned().collect();
                    let base = self.base_builds(
                        &def,
                        &failed,
                        &int_wt,
                        &asm.base_tip,
                        &asm.head,
                        &log_dir,
                        &format!("b{batch_id}-r{rounds}-base"),
                    );
                    capped!('outer);
                    match base {
                        Ok(Some(why)) => {
                            let why = format!("batch #{batch_id}: {why}");
                            self.d.landing.raise(
                                self.pid,
                                "redbase",
                                "landing",
                                &format!("{}: {why}", self.project().id),
                            );
                            self.d.poke();
                            typed_fail = Some(true);
                            break 'outer Err(why);
                        }
                        Ok(None) => {}
                        Err(e) => break 'outer Err(e),
                    }
                }
                // A run killed at its time limit, with no failing test named, is not a red to
                // search (s702): load can slow it past any limit and a subset would only finish
                // sooner. It is rerun once whole, and held when it times out again.
                let mut timeout_only = !floor && vr.only_unfinished();
                // A runner that stopped itself ("not run: out of time") proved nothing about the
                // tasks: it is not a red to rerun, blame or bisect (#2398).
                let not_run_only = !floor
                    && not_run_only(&vr.failing)
                    && vr.failed.iter().all(|n| vr.failing.contains_key(n));
                if not_run_only {
                    let names: Vec<&String> = vr.failing.values().flatten().collect();
                    let n = names.len();
                    let why = format!(
                        "batch #{batch_id}: {} did not finish: {n} script(s) were not run (out of time), so no task is blamed and the batch is held; the selection is owed to the nightly full run",
                        vr.failed.iter().cloned().collect::<Vec<_>>().join(", ")
                    );
                    self.d.landing.raise(
                        self.pid,
                        "timeout",
                        "landing",
                        &format!("{}: {why}", self.project().id),
                    );
                    self.d.poke();
                    break 'outer Err(why);
                }
                if self.yield_now() {
                    yield_batch!('outer);
                }
                // The pre-check predicted that a member breaks code on the base, and the build
                // is red: the prediction was right until proven otherwise. Those members are
                // blamed first, before any other rung (decision 3127).
                if floor {
                    let predicted: Vec<u64> = {
                        let g = self.d.landing.lock();
                        active
                            .iter()
                            .filter(|t| g.semantic_pending.contains_key(&TaskId(t.id)))
                            .map(|t| t.id)
                            .collect()
                    };
                    if !predicted.is_empty() {
                        self.park(&mut parked, &mut active, &predicted, batch_id, &vr);
                        let n = format!(
                            "batch #{batch_id}: the build is red and the pre-check had predicted it for task(s) {}; they are parked before any other rung",
                            predicted
                                .iter()
                                .map(|t| format!("#{t}"))
                                .collect::<Vec<_>>()
                                .join(", ")
                        );
                        self.say(&n);
                        provisional.clear();
                        note = n;
                        continue 'outer;
                    }
                }
                // A lint-only red whose files exactly one member touches (typically adds) is that
                // member's: parked at once, before a repair is tried (#3007). Compile errors and
                // files several members touch keep the order: fix first, then the lint blame.
                if !floor
                    && active.len() > 1
                    && vr.failing.is_empty()
                    && self.cfg.ladder.contains(&Rung::Fix)
                    && self.lint_only_red(&vr.failed.iter().cloned().collect::<Vec<_>>())
                {
                    let files = self.ev.lint_files
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .clone();
                    let text = self.ev.lint_text
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .clone();
                    let mut sole: Option<u64> = None;
                    let mut ok = !files.is_empty() && compile_errors(&text).is_empty();
                    if ok {
                        for f in &files {
                            let owners =
                                blame_by_files(std::slice::from_ref(f), &active, &self.fps);
                            match (owners.as_slice(), sole) {
                                ([o], None) => sole = Some(*o),
                                ([o], Some(s)) if *o == s => {}
                                _ => {
                                    ok = false;
                                    break;
                                }
                            }
                        }
                    }
                    if let (true, Some(id)) = (ok, sole) {
                        let ev =
                            format!("lint file {}: only task #{id} touches it", files.join(", "));
                        self.park(&mut parked, &mut active, &[id], batch_id, &vr);
                        if let Some(p) = parked.last_mut() {
                            p.reason.push_str(&format!("; evidence: {ev}"));
                            p.feedback.push_str(&format!("\n\nWhy you: {ev}"));
                        }
                        let n = format!(
                            "batch #{batch_id}: the lint red names only {}, which task #{id} alone touches; it is parked before any fix",
                            files.join(", ")
                        );
                        self.say(&n);
                        provisional.clear();
                        note = n;
                        continue 'outer;
                    }
                }
                let mut env_checked = false;
                // The fix leg racing the search (decision 3274), when `fix_race` is on. Dropped
                // (stopped and joined) however the round ends.
                let mut race_leg: Option<RaceLeg> = None;
                *self.race.lock().unwrap_or_else(|e| e.into_inner()) = None;
                // The leg's verified win ends the ladder: the branch moves to its commit.
                macro_rules! race_apply {
                    ($l:lifetime, $head:expr) => {{
                        let head: String = $head;
                        if let Err(e) = crate::fixagent::restore(&int_wt, &int_branch, &head) {
                            break $l Err(e);
                        }
                        fix_notes.extend(
                            race_leg.as_ref().map(|l| l.cell.notes()).unwrap_or_default(),
                        );
                        fix_attempts += 1;
                        asm.head = head.clone();
                        round_fix = Some(head);
                        resolved = true;
                    }};
                }
                macro_rules! race_win {
                    ($l:lifetime) => {
                        if let Some(head) = race_leg.as_ref().and_then(|l| l.cell.fix_head()) {
                            race_apply!($l, head);
                            break;
                        }
                    };
                }
                let mut ladder: std::collections::VecDeque<Option<Rung>> =
                    self.cfg.ladder.iter().copied().map(Some).collect();
                // Keep the cheap CI and lint blame paths, but give an opted-in repair priority.
                let shortcut = ladder
                    .iter()
                    .position(|r| *r == Some(Rung::Fix))
                    .map_or(0, |i| i + 1);
                ladder.insert(shortcut, None);
                'ladder: {
                while let Some(step) = ladder.pop_front() {
                    race_win!('outer);
                    rejudge!('outer, 'ladder);
                    capped!('outer);
                    // After a refused repair only the blame that runs nothing is left.
                    if hunt_over.is_some() && step.is_some() {
                        break;
                    }
                    let Some(rung) = step else {
                        // s213: a red confined to CI jobs that map to local suites is searched for
                        // locally. CI still has the last word: the next round verifies the remaining
                        // union through it once.
                        if hunt_over.is_none()
                            && !self.ev.real_ci_red.load(std::sync::atomic::Ordering::SeqCst)
                        {
                            if let Some(mapped) = self.local_suites(&def, &vr.failed) {
                                let jobs: Vec<String> = vr.failed.iter().cloned().collect();
                                let jobs_list = jobs.join(", ");
                                let suites_list = mapped.join(", ");
                                let base = self.project().base.clone();
                                // The base's own CI first: a red it has is not this batch's to find.
                                if let Ok((gh, _)) = crate::ci_watch::source(
                                    self.project(),
                                    "the landing CI comparison",
                                ) {
                                    let held = crate::ci_watch::base_red_jobs(&gh, &base, &jobs);
                                    if !held.is_empty() {
                                        break 'outer Err(format!(
                                    "{} red on {base} too: nobody is blamed and the batch is held, not bisected",
                                    held.join(", ")
                                ));
                                    }
                                }
                                let whole = self.run_local(
                                    &def,
                                    &mapped,
                                    &int_wt,
                                    &asm.base_tip,
                                    &log_dir,
                                    &format!("b{batch_id}-r{rounds}-loc"),
                                );
                                red_tests::record(
                                    &d.store,
                                    batch_id,
                                    &whole.test_report,
                                    TestRun::Round,
                                );
                                capped!('outer);
                                if let Some(e) = self.take_service_error() {
                                    break 'outer Err(e);
                                }
                                if whole.green {
                                    let why = format!(
                                "batch #{batch_id}: CI red in {jobs_list}, but {suites_list} is green here: environment difference; nobody is blamed and the batch waits for the owner"
                            );
                                    self.d.landing.raise(
                                        self.pid,
                                        "redbase",
                                        "landing",
                                        &format!("{}: {why}", self.project().id),
                                    );
                                    self.d.poke();
                                    typed_fail = Some(true);
                                    break 'outer Err(why);
                                }
                                if active.len() == 1 {
                                    let id = active[0].id;
                                    self.park(&mut parked, &mut active, &[id], batch_id, &vr);
                                    continue 'outer;
                                }
                                let excused_before = self.ledger_excused();
                                let (found, runs) = self.pin_red(
                                    &def,
                                    &batch,
                                    &lock,
                                    &active,
                                    &int_wt,
                                    &log_dir,
                                    batch_id,
                                    rounds,
                                    Some(&mapped),
                                    &mapped,
                                    None,
                                    None,
                                    None,
                                    None,
                                );
                                rejudge!('outer, 'ladder);
                                capped!('outer);
                                if let Some(e) = self.take_service_error() {
                                    break 'outer Err(e);
                                }
                                if self.take_pin_cut() {
                                    yield_batch!('outer);
                                }
                                if self.ledger_excused() != excused_before {
                                    self.hunt_restarts
                                        .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                                    ladder.push_front(step);
                                    continue;
                                }
                                match self.settle_pin(
                                    found,
                                    &runs,
                                    &mut parked,
                                    &mut active,
                                    batch_id,
                                    &vr,
                                ) {
                                    Settled::Parked(n) => {
                                        split_note = n.clone();
                                        note = n;
                                        continue 'outer;
                                    }
                                    Settled::Base(why) => {
                                        if self.freeze_fix_in(&active).is_some() {
                                            fix_notes.push(base_fix_not_blamed(&why));
                                            continue;
                                        }
                                        note = raise_base(&why, &vr, &active);
                                        base_excused = true;
                                        vr.green = true;
                                        resolved = true;
                                        break;
                                    }
                                    Settled::Inconclusive(why) => {
                                        self.say(&why);
                                        fix_notes.push(why);
                                        continue;
                                    }
                                }
                            }
                        }
                        // A lint red (or a red only in the fmt/SPDX gate tests) names its files:
                        // the tasks whose diff touches one are sent back, the rest stay (s691).
                        // The compile errors among them are blamed on the task whose diff changed
                        // what they name, not on the file they show in (#2821).
                        if let Some(files) = self.lint_blame_files(
                            &def,
                            &vr,
                            &int_wt,
                            &log_dir,
                            &format!("b{batch_id}-r{rounds}-lintblame"),
                            floor,
                        ) {
                            capped!('outer);
                            let text = self.ev.lint_text
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .clone();
                            let sig = error_signature(&text);
                            // The same error at the same place after a blame: that blame was wrong.
                            // Its tasks return to the batch, and the cause (or a bisection) decides.
                            let mut disproved: Vec<u64> = vec![];
                            if !sig.is_empty() && sig == provisional_sig && !provisional.is_empty()
                            {
                                for t in provisional.drain(..) {
                                    parked.retain(|p| p.task != t.id);
                                    disproved.push(t.id);
                                    cleared.insert(t.id);
                                    active.push(t);
                                }
                                active.sort_by_key(|t| ids.iter().position(|i| *i == t.id));
                                self.say(&format!(
                                    "batch #{batch_id}: the same error came back after task(s) {} were blamed; they return to the batch",
                                    disproved.iter().map(|i| format!("#{i}")).collect::<Vec<_>>().join(", ")
                                ));
                            } else {
                                provisional.clear();
                            }
                            let diffs: Vec<(u64, String)> = active
                                .iter()
                                .filter(|t| !disproved.contains(&t.id))
                                .map(|t| {
                                    let d = mason_landing::git::run(
                                        &self.project().path,
                                        &[
                                            "diff",
                                            "-U3",
                                            "--no-color",
                                            &format!("{}...{}", asm.base_tip, t.head),
                                        ],
                                    )
                                    .unwrap_or_default();
                                    (t.id, d)
                                })
                                .collect();
                            let by_cause = blame_by_cause(&text, &diffs);
                            let (blamed, evidence): (Vec<u64>, Vec<String>) = if !by_cause
                                .is_empty()
                            {
                                by_cause.into_iter().unzip()
                            } else if disproved.is_empty() {
                                let open: Vec<BatchTask> = active
                                    .iter()
                                    .filter(|t| !cleared.contains(&t.id))
                                    .cloned()
                                    .collect();
                                let b = blame_by_files(&files, &open, &self.fps);
                                let e = vec![format!("lint file {}", files.join(", ")); b.len()];
                                (b, e)
                            } else {
                                // Nothing explains the error but the blame that was wrong: run the
                                // restored batch again, and search it as any red.
                                continue 'outer;
                            };
                            if !blamed.is_empty() {
                                self.park(&mut parked, &mut active, &blamed, batch_id, &vr);
                                let n = parked.len();
                                for (p, ev) in parked[n - blamed.len()..].iter_mut().zip(&evidence)
                                {
                                    p.reason.push_str(&format!("; evidence: {ev}"));
                                    p.feedback.push_str(&format!("\n\nWhy you: {ev}"));
                                }
                                provisional = parked[n - blamed.len()..]
                                    .iter()
                                    .filter_map(|p| tasks.iter().find(|(t, _)| t.0 == p.task))
                                    .map(|(t, b)| BatchTask {
                                        id: t.0,
                                        branch: b.clone(),
                                        head: self
                                            .waits
                                            .iter()
                                            .find(|w| w.task == *t)
                                            .map_or_else(|| b.clone(), |w| w.head.clone()),
                                        removes: removals_in(&d.task_dir(*t)),
                                    })
                                    .collect();
                                provisional_sig = sig;
                                continue 'outer;
                            }
                        }
                        continue;
                    };
                    // Which rung of the ladder this is (#2658): reporting only.
                    {
                        let all = self.cfg.ladder.len() as u64;
                        let at = self
                            .cfg
                            .ladder
                            .iter()
                            .position(|r| *r == rung)
                            .map_or(0, |i| i as u64 + 1);
                        self.note(
                            StepId::FindingCause,
                            &format!("rung {at} of {all}: {}", rung.name()),
                            Some((at, all, "rungs", false)),
                        );
                    }
                    // A diagnosed product CI failure can be repaired, but the existing
                    // fallback ladder still stops before rerunning, blaming or bisecting it.
                    if self.ev.real_ci_red.load(std::sync::atomic::Ordering::SeqCst)
                        && rung != Rung::Fix
                    {
                        if rung == Rung::RerunFailed && self.cfg.ladder.contains(&Rung::Fix) {
                            continue;
                        }
                        break;
                    }
                    // A build failure that names no test and looks like the machine's, still red
                    // after the rerun: the base is checked for the same before any task is
                    // blamed, and where it is red there too, or cannot be checked, the batch
                    // waits instead of parking innocent tasks.
                    if matches!(
                        rung,
                        Rung::BlameByAuthor | Rung::BlameByImpact | Rung::Bisect
                    ) && !env_checked
                        && !floor
                        && active.len() > 1
                        && env_build_red(&vr)
                    {
                        env_checked = true;
                        let failed: Vec<String> = vr.failed.iter().cloned().collect();
                        // The batch's own CI jobs, before the base check replaces them.
                        let own_pages = self.ev.ci_red_pages
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .clone();
                        let at_base = self.red_at_base_alone(
                            &def, &batch, &lock, &failed, &log_dir, batch_id, rounds,
                        );
                        capped!('outer);
                        if let Some(e) = self.take_service_error() {
                            break 'outer Err(e);
                        }
                        if self.yield_now() {
                            yield_batch!('outer);
                        }
                        // At most ENV_WAIT_CAP waits over the same base: a failure that
                        // keeps coming back is then searched for as any red is, so one
                        // persistent machine fault cannot hold the project's landing forever.
                        let waits = if at_base != Some(false) {
                            env_wait_count(&self.project().id, &asm.base_tip)
                        } else {
                            0
                        };
                        if at_base != Some(false) && waits > ENV_WAIT_CAP {
                            self.say(&format!(
                                "batch #{batch_id}: the build failure with no test named came back {} times over this base; searching for its cause as for any red",
                                waits - 1
                            ));
                        } else if at_base != Some(false) {
                            let repo = crate::cifiles::site(self.project())
                                .ok()
                                .map(|s| s.gh.repo().to_string());
                            let why = env_build_reason(
                                batch_id,
                                &failed,
                                at_base,
                                &red_links(repo.as_deref(), &own_pages),
                            );
                            self.d.landing.raise(
                                self.pid,
                                "environment",
                                "landing",
                                &format!("{}: {why}", self.project().id),
                            );
                            self.d.poke();
                            break 'outer Err(why);
                        }
                    }
                    // A CI that ended cancelled, timed out, failed to start or lost its runner,
                    // with no job failing for a reason of the change, and did so again on the
                    // rerun, has verified nothing: no task is blamed and nothing is searched.
                    // The batch is held with an alert, as for a build failure of the machine's.
                    if matches!(
                        rung,
                        Rung::BlameByAuthor | Rung::BlameByImpact | Rung::Bisect
                    ) && !floor
                    {
                        let infra = self.ev.ci_infra
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .clone();
                        if let Some(infra) = infra {
                            // An earlier red of this same batch (the first run, before the
                            // rerun that found no runner) must not be reused by the next batch.
                            let _ = self.d.store.forget_red_batch_runs_over(
                                &self.project().id,
                                &asm.base_tip,
                                &run_key,
                            );
                            let repo = crate::cifiles::site(self.project())
                                .ok()
                                .map(|s| s.gh.repo().to_string());
                            let pages = self.ev.ci_red_pages
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .clone();
                            let why = format!(
                                "batch #{batch_id}: CI could not verify it ({infra}); that is the runner's or GitHub's, not a task's: nobody is blamed and the batch waits.{}",
                                red_links(repo.as_deref(), &pages)
                            );
                            self.d.landing.raise(
                                self.pid,
                                "environment",
                                "landing",
                                &format!("{}: {why}", self.project().id),
                            );
                            self.d.poke();
                            break 'outer Err(why);
                        }
                    }
                    match rung {
                        // The triage made this very rerun before the batch was called red.
                        Rung::RerunFailed if triaged => continue,
                        Rung::RerunFailed if timeout_only => {
                            let again: Vec<String> = vr.failed.iter().cloned().collect();
                            let first = vr.unfinished.clone();
                            // Only what did not finish runs again, where the cut-off run's log
                            // says what did; a suite it cannot say for runs its whole pick.
                            let plans = self.plan_cut_rerun(&def, &vr, &int_wt, &again);
                            let cut_note = plans
                                .values()
                                .map(|p| p.note.clone())
                                .collect::<Vec<_>>()
                                .join("; ");
                            self.say(&format!(
                                "batch #{batch_id} timed out in {}: rerunning {} once",
                                again.join(", "),
                                if plans.is_empty() {
                                    "it whole"
                                } else {
                                    "what did not finish"
                                }
                            ));
                            *self.cut_rest.lock().unwrap_or_else(|e| e.into_inner()) = plans;
                            let _cut_guard = CutGuard(&self.cut_rest);
                            // The rerun takes the `test-suite` slot again, and taking a slot
                            // waits out the cpu and thermal gates: it starts when the load has
                            // dropped.
                            let r2 = self.verify(
                                &def,
                                &again,
                                &int_wt,
                                &asm.base_tip,
                                &log_dir,
                                &format!("b{batch_id}-r{rounds}x"),
                            );
                            capped!('outer);
                            red_tests::record(&d.store, batch_id, &r2.test_report, TestRun::Rerun);
                            if let Some(e) = self.take_service_error() {
                                break 'outer Err(e);
                            }
                            if r2.green {
                                note = format!(
                                    "{} {TIMED_OUT_ONCE} and was green on a rerun",
                                    again.join(", ")
                                );
                                if !cut_note.is_empty() {
                                    note = format!("{note} ({cut_note})");
                                }
                                vr.green = true;
                                resolved = true;
                                break;
                            }
                            let timed_out_again = r2.only_unfinished();
                            if !timed_out_again {
                                // A different red: the ladder goes on with that one.
                                vr.failed = r2.failed;
                                vr.failing = r2.failing;
                                vr.unfinished = r2.unfinished;
                                vr.notes = r2.notes;
                                timeout_only = false;
                                self.rejudge_start(
                                    &def,
                                    &vr,
                                    active.iter().map(|t| t.id).collect(),
                                    d.store.ledger_epoch(),
                                );
                                continue;
                            }
                            // The tests still running at both kills.
                            let mut same: std::collections::BTreeMap<String, Vec<String>> =
                                Default::default();
                            for (suite, now) in &r2.unfinished {
                                let both: Vec<String> = first
                                    .get(suite)
                                    .into_iter()
                                    .flatten()
                                    .filter(|t| now.contains(t))
                                    .cloned()
                                    .collect();
                                if both.is_empty()
                                    || def.testing.suite(suite).is_none_or(|s| s.rerun.is_none())
                                {
                                    same.clear();
                                    break;
                                }
                                same.insert(suite.clone(), both);
                            }
                            if same.is_empty() {
                                let running = r2
                                    .unfinished
                                    .iter()
                                    .map(|(s, t)| {
                                        if t.is_empty() {
                                            format!("{s}: none read")
                                        } else {
                                            format!("{s}: {}", t.join(", "))
                                        }
                                    })
                                    .collect::<Vec<_>>()
                                    .join("; ");
                                // One member and nobody to split: the member is parked with
                                // the note and lands as a round of its own later, instead of
                                // the batch freezing the project's landing on the owner.
                                if active.len() == 1 {
                                    let id = active[0].id;
                                    self.park(&mut parked, &mut active, &[id], batch_id, &vr);
                                    let n = parked.len();
                                    parked[n - 1].reason.push_str(&format!(
                                        "; {TIMED_OUT_TWICE} in {} with no test running at both kills ({running})",
                                        again.join(", ")
                                    ));
                                    continue 'outer;
                                }
                                let why = format!(
                                    "batch #{batch_id} {TIMED_OUT_TWICE} in {}; no test was still running at both kills, so nobody is blamed and the batch is held. Still running at the second kill: {running}",
                                    again.join(", ")
                                );
                                self.d.landing.raise(
                                    self.pid,
                                    "timeout",
                                    "landing",
                                    &format!("{}: {why}", self.project().id),
                                );
                                self.d.poke();
                                break 'outer Err(why);
                            }
                            if active.len() == 1 {
                                let id = active[0].id;
                                self.park(&mut parked, &mut active, &[id], batch_id, &vr);
                                continue 'outer;
                            }
                            let n: usize = same.values().map(Vec::len).sum();
                            self.say(&format!(
                                "batch #{batch_id} {TIMED_OUT_TWICE} with the same {n} test(s) running: splitting it on those alone"
                            ));
                            let excused_before = self.ledger_excused();
                            let (found, runs) = self.pin_red(
                                &def,
                                &batch,
                                &lock,
                                &active,
                                &int_wt,
                                &log_dir,
                                batch_id,
                                rounds,
                                None,
                                &vr.failed.iter().cloned().collect::<Vec<_>>(),
                                Some(&same),
                                None,
                                None,
                                None,
                            );
                            rejudge!('outer, 'ladder);
                            if let Some(e) = self.take_service_error() {
                                break 'outer Err(e);
                            }
                            if self.ledger_excused() != excused_before {
                                self.hunt_restarts
                                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                                ladder.push_front(step);
                                continue;
                            }
                            match self.settle_pin(
                                found,
                                &runs,
                                &mut parked,
                                &mut active,
                                batch_id,
                                &vr,
                            ) {
                                Settled::Parked(n) => {
                                    split_note = format!("{n} ({TIMED_OUT_TWICE}; bisected on the hanging test(s) alone)");
                                    if !cut_note.is_empty() {
                                        split_note = format!("{split_note} ({cut_note})");
                                    }
                                    note = split_note.clone();
                                    continue 'outer;
                                }
                                Settled::Base(why) => {
                                    if self.freeze_fix_in(&active).is_some() {
                                        fix_notes.push(base_fix_not_blamed(&why));
                                        continue;
                                    }
                                    note = raise_base(&why, &vr, &active);
                                    base_excused = true;
                                    vr.green = true;
                                    resolved = true;
                                    break;
                                }
                                Settled::Inconclusive(why) => {
                                    self.say(&why);
                                    fix_notes.push(why);
                                    continue;
                                }
                            }
                        }
                        Rung::BlameByAuthor | Rung::BlameByImpact | Rung::Bisect
                            if timeout_only => {}
                        Rung::BlameByAuthor => {
                            // Every failing test added by one member: no run says more (#2875
                            // follow-up, decision 2625). Anything less exact falls through.
                            if floor
                                || !vr.unfinished.is_empty()
                                || !vr.timed_out.is_empty()
                                || vr.failed.is_empty()
                                || !vr
                                    .failed
                                    .iter()
                                    .all(|s| vr.failing.get(s).is_some_and(|t| !t.is_empty()))
                            {
                                continue;
                            }
                            let Some(authors) =
                                self.blame_by_author(&vr, &active, &int_wt, &asm.base_tip)
                            else {
                                continue;
                            };
                            capped!('outer);
                            let blamed: Vec<u64> = authors.keys().copied().collect();
                            for (task, found) in &authors {
                                let mut mine = BTreeMap::<String, Vec<String>>::new();
                                for a in found {
                                    mine.entry(a.suite.clone())
                                        .or_default()
                                        .push(a.test.clone());
                                }
                                red_tests::suspects(
                                    &d.store,
                                    batch_id,
                                    &mine,
                                    mine.keys()
                                        .map(|suite| {
                                            (
                                                suite.clone(),
                                                vec![mason_protocol::RedTestSuspect {
                                                    task: *task,
                                                    reason: format!(
                                                        "authorship: its diff adds {}",
                                                        found
                                                            .iter()
                                                            .filter(|a| &a.suite == suite)
                                                            .map(|a| a.file.as_str())
                                                            .collect::<BTreeSet<_>>()
                                                            .into_iter()
                                                            .collect::<Vec<_>>()
                                                            .join(", ")
                                                    ),
                                                }],
                                            )
                                        })
                                        .collect(),
                                );
                                red_tests::park_authored(&d.store, batch_id, &mine, *task);
                            }
                            self.park(&mut parked, &mut active, &blamed, batch_id, &vr);
                            let n = parked.len();
                            for p in &mut parked[n - blamed.len()..] {
                                let found = &authors[&p.task];
                                let lines: Vec<String> = found
                                    .iter()
                                    .map(|a| {
                                        let why = vr
                                            .test_report
                                            .reds
                                            .iter()
                                            .find(|r| r.suite == a.suite && r.name == a.test)
                                            .map_or(String::new(), |r| {
                                                format!(": {}", r.first_failure_line)
                                            });
                                        format!("{} ({}){why}", a.test, a.file)
                                    })
                                    .collect();
                                p.reason = format!(
                                    "red in batch #{batch_id}: its own new test(s) fail: {}",
                                    found
                                        .iter()
                                        .map(|a| a.test.as_str())
                                        .collect::<Vec<_>>()
                                        .join(", ")
                                );
                                p.feedback = format!(
                                    "Your change adds test(s) that fail in the batch (#{batch_id}); no other member touches them, so the batch was not split to find you.\n{}\n\n{}",
                                    lines.join("\n"),
                                    vr.notes.join("\n")
                                );
                            }
                            note = format!(
                                "{} blamed by authorship: {} (added by it; no split run was needed)",
                                blamed.iter().map(|t| format!("#{t}")).collect::<Vec<_>>().join(", "),
                                authors.values().flatten().map(|a| a.test.as_str()).collect::<Vec<_>>().join(", ")
                            );
                            split_note = note.clone();
                            continue 'outer;
                        }
                        Rung::RerunFailed => {
                            // A red floor is rerun as the floor, a build, not as the whole
                            // runs of the suites it names: no names, no suites, the floor.
                            let rerun: Vec<String> = if floor {
                                vec![]
                            } else {
                                vr.failed.iter().cloned().collect()
                            };
                            // The red run named its failing tests: rerun just those first,
                            // one at a time, so a red that came from load shows as green. Still
                            // red is a product red, and the ladder goes on to the search. Green
                            // is confirmed by the rerun below: nothing lands on a filtered
                            // run alone. That rerun is of the test binaries that held the
                            // failing tests when the first run reached its end and the logs
                            // name them (#2875, decision 2625), else the whole suite.
                            let mut alone_green = false;
                            if !floor
                                && !vr.failed.iter().any(|s| definition_impact.whole(s))
                                && crate::suites::can_run_alone(&def, &vr.failed, &vr.failing)
                            {
                                let n: usize = vr.failing.values().map(Vec::len).sum();
                                self.say(&format!(
                                    "batch #{batch_id} is red: rerunning the {n} failing test(s) alone"
                                ));
                                let r1 = self.run_alone(
                                    &def,
                                    &vr.failing,
                                    &int_wt,
                                    &log_dir,
                                    &format!("b{batch_id}-r{rounds}xn"),
                                    false,
                                    true,
                                );
                                red_tests::record(
                                    &d.store,
                                    batch_id,
                                    &r1.test_report,
                                    TestRun::Rerun,
                                );
                                capped!('outer);
                                if let Some(e) = self.take_service_error() {
                                    break 'outer Err(e);
                                }
                                if !r1.green {
                                    continue;
                                }
                                alone_green = true;
                            }
                            self.ev.real_ci_red
                                .store(false, std::sync::atomic::Ordering::SeqCst);
                            self.ev.floor_red
                                .store(false, std::sync::atomic::Ordering::SeqCst);
                            let (r2, confirmed) = self.confirm_rerun(
                                &def,
                                &vr,
                                &rerun,
                                alone_green,
                                &int_wt,
                                &asm.base_tip,
                                &log_dir,
                                &format!("b{batch_id}-r{rounds}"),
                                &run_key,
                            );
                            capped!('outer);
                            red_tests::record(&d.store, batch_id, &r2.test_report, TestRun::Rerun);
                            if let Some(e) = self.take_service_error() {
                                break 'outer Err(e);
                            }
                            if r2.green {
                                note = confirmed;
                                // Which jobs were infrastructure, for the batch note.
                                let judged: Vec<&String> =
                                    vr.notes.iter().filter(|n| n.ends_with(", rerun")).collect();
                                if !judged.is_empty() {
                                    note = format!(
                                        "{note} ({})",
                                        judged
                                            .iter()
                                            .map(|n| n.as_str())
                                            .collect::<Vec<_>>()
                                            .join("; ")
                                    );
                                }
                                vr.green = true;
                                resolved = true;
                                break;
                            }
                            // The rerun may itself be red for a real reason.
                            if self.ev.real_ci_red.load(std::sync::atomic::Ordering::SeqCst) {
                                vr.notes.extend(r2.notes.clone());
                            }
                        }
                        Rung::Fix => {
                            if timeout_only
                                || self.ci_infra_now()
                                || self.forced()
                                || self.land_now()
                                || !fix_rung_applies(&vr)
                            {
                                continue;
                            }
                            // A reopened batch has the same budgets as the original: the
                            // markers of its successful repairs and its failed-attempt file.
                            while fix_attempts < self.cfg.fix_attempts
                                && log_dir
                                    .join(format!("fix-attempt-{}", fix_attempts + 1))
                                    .exists()
                            {
                                fix_attempts += 1;
                            }
                            if fix_attempts >= self.cfg.fix_attempts {
                                continue;
                            }
                            // Failed attempts use their own budget, and none is retried on the
                            // red it already failed on.
                            let failed_before = crate::fixagent::failures(&log_dir);
                            // A lint red has no failing tests: its output tells reds apart.
                            let detail = if vr.failing.is_empty()
                                && self
                                    .cfg
                                    .tier("lint")
                                    .is_some_and(|t| t.suites.iter().any(|s| vr.failed.contains(s)))
                            {
                                let text = self.ev.lint_text
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .clone();
                                format!("{}{}", error_signature(&text), lint_places(&text))
                            } else {
                                String::new()
                            };
                            let signature =
                                crate::fixagent::signature_with(&vr.failed, &vr.failing, &detail);
                            if failed_before.len() >= self.cfg.fix_failures {
                                fix_notes.push(format!(
                                    "fix-forward skipped ({} failed attempts, the fix_failures cap)",
                                    failed_before.len()
                                ));
                                continue;
                            }
                            if failed_before.iter().any(|(_, s)| *s == signature) {
                                fix_notes.push(
                                    "fix-forward skipped (an attempt already failed on this red)"
                                        .to_string(),
                                );
                                continue;
                            }
                            let base_fix = !floor
                                && d.store.freezes().ok().is_some_and(|v| {
                                    v.iter().any(|f| {
                                        f.project == self.project().id
                                            && f.fix_task
                                                .is_some_and(|t| active.iter().any(|a| a.id == t))
                                    })
                                });
                            if base_fix {
                                // The batch carries the freeze's own fix: its red is the
                                // base's red, so judge it on the merged head, not the base.
                                let r = self.run_alone(
                                    &def,
                                    &vr.failing,
                                    &int_wt,
                                    &log_dir,
                                    &format!("b{batch_id}-r{rounds}-merged"),
                                    false,
                                    true,
                                );
                                red_tests::record(
                                    &d.store,
                                    batch_id,
                                    &r.test_report,
                                    TestRun::Rerun,
                                );
                                capped!('outer);
                                if let Some(e) = self.take_service_error() {
                                    break 'outer Err(e);
                                }
                                if r.green {
                                    note = "the base-fix task's red checks are green on the merged head"
                                        .to_string();
                                    vr.green = true;
                                    resolved = true;
                                    break;
                                }
                                // Still red: the fix did not fix it. That is the task's to
                                // finish, so it goes back to its agent with the checks named;
                                // the freeze already in force stays, and no new one is raised.
                                let names = red_check_names(&vr);
                                let why = format!(
                                    "batch #{batch_id}: the base-fix task's merged result is still red on: {names}"
                                );
                                let ids: Vec<u64> = active.iter().map(|t| t.id).collect();
                                self.park(&mut parked, &mut active, &ids, batch_id, &vr);
                                let n = parked.len();
                                for p in &mut parked[n - ids.len()..] {
                                    p.reason = why.clone();
                                    p.feedback = format!(
                                        "Your change is the fix for the base's red, but these checks are still red on the merged result (batch #{batch_id}): {names}\n{}",
                                        vr.notes.join("\n")
                                    );
                                }
                                break 'outer Err(why);
                            }
                            // No repair is started for a test the ledger holds, however it
                            // failed here (s3879); one that is not held is all it is given.
                            let held_members: Vec<u64> = active.iter().map(|t| t.id).collect();
                            if !floor
                                && crate::landing_rejudge::all_held(&d.store, &vr, &held_members)
                            {
                                fix_notes.push(
                                    "fix-forward skipped: every red test is known red".to_string(),
                                );
                                continue;
                            }
                            let mut fix_red = red_copy(&vr);
                            crate::landing_rejudge::drop_held(&d.store, &mut fix_red, &held_members);
                            if self.cfg.fix_race {
                                if race_leg.is_some() {
                                    continue;
                                }
                                if !self.ci_jobs_of(&vr).is_empty() {
                                    fix_notes.push(
                                        "fix race skipped: the red is CI's, the search runs alone"
                                            .to_string(),
                                    );
                                    continue;
                                }
                                let repo = crate::cifiles::site(self.project())
                                    .ok()
                                    .map(|s| s.gh.repo().to_string());
                                let inputs = RaceInputs {
                                    def: (*def).clone(),
                                    asm: asm.clone(),
                                    active: active.clone(),
                                    suites: suites.clone(),
                                    red: red_copy(&fix_red),
                                    log_dir: log_dir.clone(),
                                    int_wt: int_wt.clone(),
                                    int_branch: int_branch.clone(),
                                    batch_id,
                                    round: rounds,
                                    fix_attempts,
                                    failed_before: failed_before.clone(),
                                    signature: signature.clone(),
                                    floor,
                                    links: red_links(
                                        repo.as_deref(),
                                        &self
                                            .ev
                                            .ci_red_pages
                                            .lock()
                                            .unwrap_or_else(|e| e.into_inner())
                                            .clone(),
                                    ),
                                    lint: self
                                        .ev
                                        .lint_where
                                        .lock()
                                        .unwrap_or_else(|e| e.into_inner())
                                        .clone(),
                                };
                                match self.race_start(inputs) {
                                    Ok(leg) => {
                                        self.say(&format!(
                                            "batch #{batch_id}: fix-forward runs beside the search"
                                        ));
                                        race_leg = Some(leg);
                                    }
                                    Err(e) => fix_notes
                                        .push(format!("fix race not started ({e}): the search runs alone")),
                                }
                                continue;
                            }
                            if !floor {
                                let at_base = self.fix_base_reading(
                                    &def,
                                    &vr,
                                    batch.int_wt,
                                    batch.int_branch,
                                    &asm,
                                    &log_dir,
                                    batch_id,
                                    rounds,
                                );
                                capped!('outer);
                                if let Some(e) = self.take_service_error() {
                                    break 'outer Err(e);
                                }
                                if self.yield_now() {
                                    yield_batch!('outer);
                                }
                                match at_base {
                                    Ok(Some(true)) => {
                                        let evidence = base_proof(
                                            &RedShape::of(&vr),
                                            &self.ev.probe_runs
                                                .lock()
                                                .unwrap_or_else(|e| e.into_inner()),
                                        )
                                        .unwrap_or_else(|_| {
                                            "the base's own CI run shows the failing jobs red"
                                                .to_string()
                                        });
                                        let why = base_red_why(batch_id, &vr, &evidence);
                                        // The base-fix task's own batch: the base is red until it
                                        // lands, so a red here means the fix did not fix it. Send
                                        // that task back with the real errors; no new freeze (#2920).
                                        if let Some(fix) = self.freeze_fix_in(&active) {
                                            self.park_failed_fix(
                                                &mut parked,
                                                &mut active,
                                                fix,
                                                batch_id,
                                                &vr,
                                                &log_dir,
                                            );
                                            note = format!(
                                                "the base-fix task #{fix} is red in {}: it did not fix the base, sent back",
                                                vr.failed.iter().cloned().collect::<Vec<_>>().join(", ")
                                            );
                                            continue 'outer;
                                        }
                                        note = raise_base(&why, &vr, &active);
                                        base_excused = true;
                                        vr.green = true;
                                        resolved = true;
                                        break;
                                    }
                                    Ok(Some(false)) => {}
                                    Ok(None) => continue,
                                    Err(e) => break 'outer Err(e),
                                }
                            }
                            'attempt: {
                                // Every attempt has its own number; `fix_attempts` counts the
                                // successful ones only.
                                let number = fix_attempts + failed_before.len() + 1;
                                let prefix = format!("b{batch_id}-r{rounds}-fix{number}");
                                if let Err(e) = crate::fixagent::begin(&log_dir, &signature) {
                                    self.say(&format!(
                                        "could not reserve fix-forward attempt: {e}"
                                    ));
                                    break 'attempt;
                                }
                                self.record(
                                    batch_id, "fixing", &landed, &parked, &note, &asm.head, false,
                                );
                                let repair = self.fix_round(
                                    &def, &batch, &asm, &active, &suites, &fix_red, &log_dir,
                                    &prefix, batch_id,
                                );
                                // The fix attempt is over: back to finding the cause (a
                                // new round enters its own steps).
                                if repair.is_err() {
                                    self.step(StepId::FindingCause);
                                }
                                let (outcome, detail) = match &repair {
                                    Ok(head) => ("fixed", head.as_str()),
                                    Err(failure) => failure.result(),
                                };
                                // A stop by the owner is no failure of the repair: nothing is
                                // remembered against the red.
                                crate::fixagent::finish(
                                    &log_dir,
                                    &signature,
                                    repair
                                        .as_ref()
                                        .err()
                                        .filter(|f| !matches!(f, crate::fixagent::Failure::Stopped(_)))
                                        .map(|_| outcome),
                                );
                                if repair.is_ok() {
                                    fix_attempts += 1;
                                    let marker =
                                        log_dir.join(format!("fix-attempt-{fix_attempts}"));
                                    if let Err(e) = std::fs::write(marker, &signature) {
                                        self.say(&format!(
                                            "could not remember fix-forward attempt: {e}"
                                        ));
                                    }
                                }
                                crate::fixagent::record(
                                    d,
                                    crate::fixagent::Record {
                                        at_ms: now_ms(),
                                        batch: batch_id,
                                        project: &p.id,
                                        round: rounds,
                                        attempt: number,
                                        outcome,
                                        detail,
                                        mode: "serial",
                                        won: false,
                                        search_ms: 0,
                                        probes: 0,
                                    },
                                );
                                let one_line: String = detail
                                    .split_whitespace()
                                    .collect::<Vec<_>>()
                                    .join(" ")
                                    .chars()
                                    .take(1000)
                                    .collect();
                                let budget = if repair.is_ok() {
                                    format!(
                                        "counted against fix_attempts, {} of {}",
                                        fix_attempts, self.cfg.fix_attempts
                                    )
                                } else {
                                    format!(
                                        "failed: counted against fix_failures, {} of {}, not against fix_attempts",
                                        failed_before.len() + 1,
                                        self.cfg.fix_failures
                                    )
                                };
                                fix_notes
                                    .push(format!("fix-forward {outcome} ({one_line}) [{budget}]"));
                                if let Ok(head) = repair {
                                    asm.head = head.clone();
                                    round_fix = Some(head);
                                    resolved = true;
                                    break 'attempt;
                                }
                                if let Err(e) =
                                    crate::fixagent::restore(&int_wt, &int_branch, &asm.head)
                                {
                                    break 'outer Err(e);
                                }
                                // Failure of the verification service is handled by the original
                                // ladder using the original red and its own service results.
                                let _ = self.take_service_error();
                                capped!('outer);
                                if self.yield_now() {
                                    yield_batch!('outer);
                                }
                            }
                            if resolved {
                                break;
                            }
                            if self
                                .gate_refused
                                .swap(false, std::sync::atomic::Ordering::SeqCst)
                            {
                                hunt_over = Some(
                                    "the fix-forward was refused by a gate, which ends the search for the cause"
                                        .to_string(),
                                );
                            }
                        }
                        Rung::BlameByImpact => {
                            let fps: Vec<(u64, &Footprint)> = active
                                .iter()
                                .filter_map(|t| self.fps.get(&t.id).map(|f| (t.id, f)))
                                .collect();
                            let blamed = plan::blame_by_impact(&vr.failed, &fps);
                            if !vr.failing.is_empty() {
                                let candidates = vr
                                    .failing
                                    .keys()
                                    .map(|suite| {
                                        let suspects = fps
                                            .iter()
                                            .filter(|(id, f)| {
                                                blamed.contains(id) && f.suites.contains(suite)
                                            })
                                            .map(|(id, f)| mason_protocol::RedTestSuspect {
                                                task: *id,
                                                reason: format!(
                                                    "changed files impact {suite}: {}",
                                                    f.files
                                                        .iter()
                                                        .take(5)
                                                        .cloned()
                                                        .collect::<Vec<_>>()
                                                        .join(", ")
                                                ),
                                            })
                                            .collect();
                                        (suite.clone(), suspects)
                                    })
                                    .collect();
                                red_tests::suspects(&d.store, batch_id, &vr.failing, candidates);
                            }
                            if !blamed.is_empty() && active.len() == 1 {
                                self.park(&mut parked, &mut active, &blamed, batch_id, &vr);
                                continue 'outer;
                            }
                            // Impact says who might be to blame, not who is (#2100): the blamed
                            // tasks alone are run, and only the ones a run proves red go back.
                            // A subset that is green alone, or red on the base, leaves the
                            // search to the next rung over every task.
                            if !blamed.is_empty() && blamed.len() < active.len() {
                                suspects = Some(blamed.clone());
                                let sub: Vec<BatchTask> = active
                                    .iter()
                                    .filter(|t| blamed.contains(&t.id))
                                    .cloned()
                                    .collect();
                                let excused_before = self.ledger_excused();
                                let (found, runs) = self.pin_red(
                                    &def,
                                    &batch,
                                    &lock,
                                    &sub,
                                    &int_wt,
                                    &log_dir,
                                    batch_id,
                                    rounds,
                                    None,
                                    &vr.failed.iter().cloned().collect::<Vec<_>>(),
                                    // The red run named its failing tests: each subset runs
                                    // just those, as a bisect does, not the red suites whole.
                                    (!floor
                                        && !vr.failed.iter().any(|s| definition_impact.whole(s))
                                        && crate::suites::can_run_alone(
                                            &def,
                                            &vr.failed,
                                            &vr.failing,
                                        ))
                                    .then_some(&vr.failing),
                                    None,
                                    None,
                                    None,
                                );
                                rejudge!('outer, 'ladder);
                                capped!('outer);
                                if let Some(e) = self.take_service_error() {
                                    break 'outer Err(e);
                                }
                                if self.take_pin_cut() {
                                    yield_batch!('outer);
                                }
                                if self.ledger_excused() != excused_before {
                                    self.hunt_restarts
                                        .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                                    ladder.push_front(step);
                                    continue;
                                }
                                race_win!('outer);
                                if matches!(&found, plan::Pin::Groups(g) if !g.is_empty()) {
                                    if let Some(l) = &race_leg {
                                        if !l.cell.search_commits() {
                                            race_win!('outer);
                                        }
                                    }
                                    if let Settled::Parked(n) = self.settle_pin(
                                        found,
                                        &runs,
                                        &mut parked,
                                        &mut active,
                                        batch_id,
                                        &vr,
                                    ) {
                                        note = format!(
                                            "{n} (blamed by impact: {}; each was run alone)",
                                            blamed
                                                .iter()
                                                .map(|t| format!("#{t}"))
                                                .collect::<Vec<_>>()
                                                .join(", ")
                                        );
                                        split_note = note.clone();
                                        continue 'outer;
                                    }
                                }
                            }
                        }
                        Rung::Bisect => {
                            if active.len() == 1 {
                                let id = active[0].id;
                                self.park(&mut parked, &mut active, &[id], batch_id, &vr);
                                continue 'outer;
                            }
                            // The task the failure points at, tried alone first: one round, and
                            // when it is red alone nothing else is run. Green alone, or nobody
                            // singled out, the search goes on over every task.
                            let guess = self.suspect_of(&vr, &active, &int_wt, &asm.base_tip);
                            // The failing tests the red run named, when every red suite
                            // has some and a `rerun` template: the search runs just those.
                            let alone = (!floor
                                && !vr.failed.iter().any(|s| definition_impact.whole(s))
                                && crate::suites::can_run_alone(&def, &vr.failed, &vr.failing))
                            .then(|| vr.failing.clone());
                            // A half that passed its split and landed while the search
                            // goes on (#1396): it is landed for good, whatever the search
                            // finds next, so its tasks are told at once.
                            let race_cell = race_leg.as_ref().map(|l| l.cell.clone());
                            let mut on_early = |ids: &[u64], c: String, onto: String| {
                                // A half that lands closes the race: the search's answer stands.
                                if let Some(c) = &race_cell {
                                    c.search_commits();
                                }
                                // The revert of a red base (1401) takes a batch back to one
                                // base: a batch that pushed twice has none it can name.
                                let onto = if early_ids.is_empty() {
                                    onto
                                } else {
                                    String::new()
                                };
                                let _ = d.store.set_batch_base(batch_id, &onto);
                                early_ids.extend_from_slice(ids);
                                early_commits.push(c.clone());
                                landed.extend_from_slice(ids);
                                commit = c;
                                let names = early_ids
                                    .iter()
                                    .map(|t| format!("#{t}"))
                                    .collect::<Vec<_>>()
                                    .join(", ");
                                early_note = format!(
                                    "{names} landed early: a sub-batch of the split, green on the red test(s) and on what the red round had not proven, while the rest was still being searched for the red; {}",
                                    self.sub_notes
                                        .lock()
                                        .unwrap_or_else(|e| e.into_inner())
                                        .join("; ")
                                );
                                self.record(
                                    batch_id,
                                    "red",
                                    &landed,
                                    &parked,
                                    &format!("{early_note}; the rest is still being searched"),
                                    &commit,
                                    false,
                                );
                                for id in ids {
                                    let _ = d.store.clear_landing_flag(*id);
                                    if let Some(w) = self.waits.iter().find(|w| w.task.0 == *id) {
                                        self.early_runs
                                            .lock()
                                            .unwrap_or_else(|e| e.into_inner())
                                            .push(w.run);
                                        self.d.progress_message(
                                            w.run,
                                            &format!(
                                                "landed in batch #{batch_id} ahead of the rest of it, which is still being searched for a red"
                                            ),
                                        );
                                    }
                                    if delivered.insert(*id) {
                                        deliver(d, TaskId(*id), Verdict::Landed);
                                    }
                                }
                                // A restart from here must not wait for these (#3898).
                                self.point("batch_landed_early");
                            };
                            let excused_before = self.ledger_excused();
                            let (found, runs) = self.pin_red(
                                &def,
                                &batch,
                                &lock,
                                &active,
                                &int_wt,
                                &log_dir,
                                batch_id,
                                rounds,
                                None,
                                &vr.failed.iter().cloned().collect::<Vec<_>>(),
                                alone.as_ref(),
                                guess,
                                Some((&tested, &mut on_early)),
                                Some(RedRound {
                                    vr: &vr,
                                    suites: &suites,
                                    delta: plan.is_some(),
                                }),
                            );
                            active.retain(|t| !early_ids.contains(&t.id));
                            capped!('outer);
                            if let Some(e) = self.take_service_error() {
                                break 'outer Err(e);
                            }
                            if self.take_pin_cut() {
                                yield_batch!('outer);
                            }
                            rejudge!('outer, 'ladder);
                            capped!('outer);
                            if self.ledger_excused() != excused_before {
                                self.hunt_restarts
                                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                                ladder.push_front(step);
                                continue;
                            }
                            // The leg's verified win discards the search's answer; a search
                            // answer that names someone closes the race.
                            race_win!('outer);
                            if let Some(l) = &race_leg {
                                l.cell
                                    .probes
                                    .store(runs.len(), std::sync::atomic::Ordering::SeqCst);
                                if matches!(&found, plan::Pin::Groups(g) if !g.is_empty())
                                    && !l.cell.search_commits()
                                {
                                    race_win!('outer);
                                }
                            }
                            let parked_before = parked.len();
                            match self.settle_pin(
                                found,
                                &runs,
                                &mut parked,
                                &mut active,
                                batch_id,
                                &vr,
                            ) {
                                Settled::Parked(mut n) => {
                                    if race_leg.is_some() {
                                        for p in &mut parked[parked_before..] {
                                            p.feedback.push_str(&format!(
                                                "\n\nA fix-forward repair raced the search for this red. If it made a commit, that commit is unverified and is saved as fix-race-<n>.patch in the batch's log directory (batch #{batch_id}); it was not landed."
                                            ));
                                        }
                                    }
                                    if let Some(l) = &race_leg {
                                        let extra = l.cell.notes();
                                        if !extra.is_empty() {
                                            n = format!("{n}; {}", extra.join("; "));
                                        }
                                    }
                                    if let Some(g) = guess.filter(|g| {
                                        n.contains(&format!("#{g} reproduces it alone"))
                                    }) {
                                        n = format!(
                                            "{n} (the failure pointed at #{g}: tried alone first)"
                                        );
                                    }
                                    if let Some(a) = &alone {
                                        let k: usize = a.values().map(Vec::len).sum();
                                        n = format!("{n} (bisected on {k} failing test(s))");
                                    }
                                    if !early_note.is_empty() {
                                        n = format!("{early_note}; {n}");
                                    }
                                    carry = Some(self.split_carry(
                                        &def,
                                        &vr,
                                        alone.as_ref(),
                                        &asm,
                                        &suites,
                                        &tested,
                                        &active,
                                        &early_ids,
                                        &early_commits,
                                    ));
                                    split_note = n.clone();
                                    note = n;
                                    continue 'outer;
                                }
                                Settled::Base(why) => {
                                    if let Some(l) = &race_leg {
                                        if !l.cell.search_commits() {
                                            race_win!('outer);
                                        }
                                    }
                                    if self.freeze_fix_in(&active).is_some() {
                                        fix_notes.push(base_fix_not_blamed(&why));
                                        continue;
                                    }
                                    note = raise_base(&why, &vr, &active);
                                    base_excused = true;
                                    vr.green = true;
                                    resolved = true;
                                    break;
                                }
                                Settled::Inconclusive(why) => {
                                    self.say(&why);
                                    fix_notes.push(why);
                                    continue;
                                }
                            }
                        }
                        Rung::Ask => break,
                    }
                }
                if !resolved {
                    rejudge!('outer, 'ladder);
                }
                }
                if !resolved {
                    capped!('outer);
                    if let Some(why) = hunt_over.clone() {
                        end_hunt!('outer, why);
                    }
                }
                if !resolved {
                    if let Some(l) = &race_leg {
                        // The search found nothing to park: the leg has the rest of its
                        // fix_timeout before every task goes back.
                        if l.cell.fix_head().is_none() && !l.cell.stopped() {
                            let left = self.cfg.fix_timeout.saturating_sub(l.began.elapsed());
                            l.cell.wait_done(left);
                        }
                        if !l.cell.search_commits() {
                            if let Some(head) = l.cell.fix_head() {
                                race_apply!('outer, head);
                            }
                        } else {
                            fix_notes.extend(l.cell.notes());
                        }
                    }
                }
                if !resolved {
                    // Before every task goes back, a light session reads the failing tests, each
                    // task's diff and what the ladder found, and may name one task (or an
                    // interacting pair) to send back with a note (#2100). It names none: every
                    // task goes back as before.
                    if self.cfg.llm_blame
                        && active.len() > 1
                        && !self.ev.real_ci_red.load(std::sync::atomic::Ordering::SeqCst)
                    {
                        let ids: Vec<u64> = active.iter().map(|t| t.id).collect();
                        let p = self.project().clone();
                        let per_task: Vec<(u64, String)> = active
                            .iter()
                            .map(|t| {
                                let stat =
                                    git::run(&p.path, &["diff", "--stat", &asm.base_tip, &t.head])
                                        .unwrap_or_default();
                                (t.id, mason_landing::judge::tail(&stat, 40))
                            })
                            .collect();
                        let failed_list = vr.failed.iter().cloned().collect::<Vec<_>>().join(", ");
                        let failing = vr
                            .failing
                            .iter()
                            .flat_map(|(s, t)| t.iter().map(move |t| format!("{s}: {t}")))
                            .collect::<Vec<_>>()
                            .join("\n");
                        let notes = format!(
                            "{}\n{}",
                            split_note,
                            mason_landing::judge::tail(&vr.notes.join("\n"), 60)
                        );
                        let prompt = mason_landing::judge::ask_prompt(
                            &failed_list,
                            &failing,
                            &per_task,
                            &notes,
                        );
                        let reply = crate::blamejudge::ask(
                            d,
                            TaskId(ids[0]),
                            &p,
                            &int_wt,
                            &format!("batch #{batch_id} blame"),
                            &prompt,
                        );
                        let _ = std::fs::write(
                            log_dir.join(format!("b{batch_id}-r{rounds}-blame-judge.txt")),
                            format!(
                                "{prompt}\n\nReply: {}\n",
                                reply.as_ref().map_or("none".to_string(), |r| r.to_string())
                            ),
                        );
                        if let Some(sb) = reply
                            .as_ref()
                            .and_then(|r| mason_landing::judge::send_back_of(r, &ids))
                        {
                            let names = sb
                                .tasks
                                .iter()
                                .map(|t| format!("#{t}"))
                                .collect::<Vec<_>>()
                                .join(" and ");
                            let why = format!(
                                "red in batch #{batch_id}: {failed_list}; a review of the red points at {names}: {}",
                                sb.reason
                            );
                            let jobs = self.ci_jobs_of(&vr);
                            for t in &sb.tasks {
                                self.leave_jobs(*t, &jobs);
                                crate::batch_jobs::record_landing_red(
                                    &self.d,
                                    TaskId(*t),
                                    &vr.failed,
                                    &vr.failing,
                                );
                                parked.push(Parked {
                                    task: *t,
                                    reason: why.clone(),
                                    feedback: self.with_ci_logs(
                                        *t,
                                        format!(
                                            "Batch #{batch_id} is red in {failed_list} and the red could not be pinned by running tasks alone. A review of the evidence points at your change ({names}).\n{}\n{}",
                                            sb.note,
                                            vr.notes.join("\n")
                                        ),
                                    ),
                                    conflict: false,
                                });
                            }
                            active.retain(|t| !sb.tasks.contains(&t.id));
                            note = format!("{why}; the rest went on");
                            split_note = note.clone();
                            continue 'outer;
                        }
                    }
                    // Asking: the owner is told by an alert; nothing lands, and the batch's
                    // tasks go back with the evidence rather than waiting on a guess.
                    let all: Vec<u64> = active.iter().map(|t| t.id).collect();
                    let failed_list = vr.failed.iter().cloned().collect::<Vec<_>>().join(", ");
                    let why = if self.ev.real_ci_red.load(std::sync::atomic::Ordering::SeqCst) {
                        format!(
                            "batch #{batch_id} is red in {failed_list}: CI reports a real failure ({}), not rerun",
                            vr.notes
                                .iter()
                                .filter(|n| n.ends_with("real failure, not rerun"))
                                .cloned()
                                .collect::<Vec<_>>()
                                .join("; ")
                        )
                    } else {
                        format!(
                            "batch #{batch_id} is red in {failed_list} and the red cannot be pinned on one task"
                        )
                    };
                    let _ = d.store.set_batch(
                        batch_id,
                        "red",
                        &landed
                            .iter()
                            .map(u64::to_string)
                            .collect::<Vec<_>>()
                            .join(","),
                        &listed,
                        &why,
                        &asm.head,
                        false,
                        now_ms(),
                    );
                    for t in &all {
                        crate::batch_jobs::record_landing_red(
                            &self.d,
                            TaskId(*t),
                            &vr.failed,
                            &vr.failing,
                        );
                        parked.push(Parked {
                            task: *t,
                            reason: why.clone(),
                            feedback: self
                                .with_ci_logs(*t, format!("{why}.\n{}", vr.notes.join("\n"))),
                            conflict: false,
                        });
                    }
                    active.clear();
                    break Err(why);
                }
            }
            self.point("batch_verified");
            // A union that builds shows the base builds: an alert about it is over.
            // A red excused as the base's own was just raised: its alert and freeze stay.
            if !base_excused {
                self.d.landing.clear(self.pid, "redbase");
                let _ = self.d.store.clear_freeze(&self.project().id);
            } else {
                // The base's own red says nothing about the batch size (#3134).
                let _ = self
                    .d
                    .store
                    .clear_batch_went_red(self.batch_id.load(std::sync::atomic::Ordering::SeqCst));
                // The ladder's runs left the integration worktree on a sub-batch: put it back on
                // the assembled union that is about to be promoted.
                let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
                let wt = batch.int_wt;
                let _ = git::run(wt, &["merge", "--abort"]);
                if git::run(
                    wt,
                    &["checkout", "--force", "-B", batch.int_branch, &asm.head],
                )
                .is_err()
                    || git::run(wt, &["reset", "--hard", "--quiet", &asm.head]).is_err()
                {
                    break 'outer Err("could not put the integration worktree back on the verified union".to_string());
                }
                let _ = git::run(wt, &["clean", "-fd", "--quiet"]);
            }

            // -- promote
            {
                let gone: Vec<String> = active
                    .iter()
                    .filter(|t| self.left(t.id))
                    .map(|t| format!("#{}", t.id))
                    .collect();
                let moved = mason_landing::batch::moved_after_testing(&active, &tested);
                if !gone.is_empty() || !moved.is_empty() {
                    for id in &moved {
                        if !self.left(*id) {
                            parked.push(Parked {
                                task: *id,
                                reason: "its branch moved after testing".into(),
                                feedback: "Your branch moved after the batch tested it, so it was not landed. Submit it again.".into(),
                                conflict: false,
                            });
                        }
                    }
                    self.drop_left(&active);
                    active.retain(|t| !self.left(t.id) && !moved.contains(&t.id));
                    if !gone.is_empty() {
                        note = format!("{} left the batch: retried or canceled", gone.join(", "));
                    }
                    if active.is_empty() {
                        break Ok(());
                    }
                    continue 'outer;
                }
            }
            self.record(
                batch_id,
                "promoting",
                &landed,
                &parked,
                &note,
                &asm.head,
                false,
            );
            let union_fp = Footprint {
                files: batch.union_diff(&asm).into_iter().collect(),
                suites: suites.iter().cloned().collect(),
                ..Default::default()
            };
            let impacts = |path: &str| -> Vec<String> {
                let paths = Some(vec![path.to_string()]);
                let impact = if path == mason_definition::definition_change::PATH {
                    let head = git::rev_parse(&p.path, &batch.base_ref()).unwrap_or_default();
                    Impact::between(&p.path, paths, &asm.base_tip, &head, &d.caps_for(&p))
                } else {
                    Impact::paths(paths)
                };
                impact.names(&def.testing.impact, suites.clone())
            };
            let legacy = self.legacy_cmd(&def);
            let wt_for_cmd = int_wt.clone();
            // The suites a moved base made this landing skip (P4).
            let owed_moved = std::cell::RefCell::new(BTreeSet::<String>::new());
            let fixed_forward = round_fix.is_some();
            let verify_moved = |moved: &[String]| -> bool {
                if force {
                    return true;
                }
                let outside = self.cfg.mode.uses_candidate_ref();
                // The regression set alone is not a test tier: the legacy path still re-tests.
                if suites.iter().all(|s| s == crate::suites::REGRESSION_SUITE) && !outside {
                    let Some(cmds) = legacy.as_ref() else {
                        return true;
                    };
                    // Under a step host, so a restarted daemon finds the run again.
                    let tree = crate::hostedcheck::tree_key(&wt_for_cmd);
                    let members = self.members(&def);
                    // `skippable`: a skip (not only a force) stops it. The rebuild is not: a
                    // skipped test leaves the build a batch must still pass.
                    let spec =
                        |prefix: &str, cmd: &str, skippable: bool| crate::hostedcheck::CheckSpec {
                            id_prefix: format!("b{batch_id}-{prefix}"),
                            log_dir: log_dir.clone(),
                            cmd: cmd.to_string(),
                            build: None,
                            cwd: wt_for_cmd.clone(),
                            env: vec![],
                            limit: p.test_timeout,
                            tree: tree.clone(),
                            holds: Default::default(),
                            label: prefix.to_string(),
                            stop: {
                                let (d, m) = (d.clone(), members.clone());
                                Some(Arc::new(move || {
                                    if skippable {
                                        m.stop_running(&d, "")
                                    } else {
                                        m.forced(&d)
                                    }
                                }))
                            },
                            place: None,
                            global: true,
                            reuse_delivered: false,
                        };
                    // The base moved: the union is linted again, tests skipped or not (s521).
                    let lint = self.lint_checks(
                        &def,
                        &wt_for_cmd,
                        &log_dir,
                        &format!("b{batch_id}-r{rounds}-relint"),
                    );
                    if !lint.green {
                        tracing::warn!(
                            batch = batch_id,
                            "the lint check is red after the base moved: {}",
                            lint.notes.join("; ")
                        );
                        return false;
                    }
                    // A build first, as the test step does, holding one `compile`
                    // slot; the re-test then holds the rest of what the test step uses.
                    if let Some(build) = &cmds.build {
                        match self.landing_check(
                            &def,
                            d,
                            &spec("rebuild", build, false),
                            crate::sched::needs_of(&crate::jobs::build_uses(), None),
                        ) {
                            Ok(o) if o.stopped.is_some() => {
                                tracing::info!(
                                    batch = batch_id,
                                    "the rebuild was stopped: {}",
                                    o.stopped.unwrap_or_default()
                                );
                                return true;
                            }
                            Ok(o) if o.passed && all_immune => {
                                tracing::info!(
                                    batch = batch_id,
                                    "the base moved: rebuilt; not re-tested, every task is \
                                     immune to testing"
                                );
                                return true;
                            }
                            Ok(o) if o.passed && tests_skipped => {
                                tracing::info!(
                                    batch = batch_id,
                                    "the base moved: rebuilt; not re-tested, every task's \
                                     testing was skipped; running the fast tier"
                                );
                                // Small enough to run again on the moved base (s509).
                                let t = self.fast_tests(
                                    &def,
                                    &wt_for_cmd,
                                    &asm.base_tip,
                                    &log_dir,
                                    &format!("b{batch_id}-rebuild"),
                                );
                                return t.green;
                            }
                            Ok(o) if o.passed => {}
                            Ok(_) => return false,
                            Err(e) => {
                                tracing::warn!(
                                    batch = batch_id,
                                    "the re-test's build gave no result: {e}"
                                );
                                return false;
                            }
                        }
                    }
                    // The re-test holds what the test step uses, as any test does; the
                    // wait for it is outside the command's timeout.
                    let spec = spec("retest", &cmds.test, true);
                    return match self.landing_check(
                        &def,
                        d,
                        &spec,
                        self.test_step_needs(&def, cmds.build.is_some()),
                    ) {
                        Ok(o) if o.stopped.is_some() => {
                            tracing::info!(
                                batch = batch_id,
                                "the re-test was stopped, green for the batch: {}",
                                o.stopped.unwrap_or_default()
                            );
                            true
                        }
                        Ok(o) => {
                            if o.passed {
                                if let Some(t) = crate::cmdreuse::content_tree(&wt_for_cmd) {
                                    let key = crate::cmdreuse::command_key(
                                        cmds.build.as_deref(),
                                        &cmds.test,
                                    );
                                    crate::cmdreuse::record_green(
                                        d,
                                        &t,
                                        &key,
                                        &format!("landing re-test of batch {batch_id}"),
                                    );
                                }
                            }
                            o.passed || self.known_red_only(&def, &log_dir, &o, batch_id)
                        }
                        Err(e) => {
                            tracing::warn!(batch = batch_id, "the re-test gave no result: {e}");
                            false
                        }
                    };
                }
                // A moved base means CI runs again on the new tip, whatever moved.
                if fixed_forward {
                    let prefix = format!("b{batch_id}-r{rounds}-fix-fold");
                    return self
                        .verify(&def, &suites, &wt_for_cmd, &asm.base_tip, &log_dir, &prefix)
                        .green;
                }
                if !outside && !plan::needs_reverify(moved, &union_fp, &impacts) {
                    return true;
                }
                let prefix = format!("b{batch_id}-r{rounds}-fold");
                if outside {
                    return self
                        .verify(&def, &suites, &wt_for_cmd, &asm.base_tip, &log_dir, &prefix)
                        .green;
                }
                // Lint and the build on the folded tree; the suites are owed (P4), unless
                // testing was skipped or waived for every task, where the skip debts say so.
                let r = self.moved_checks(&def, &wt_for_cmd, &asm.base_tip, &log_dir, &prefix);
                if r.green && !tests_skipped && !all_immune {
                    owed_moved.borrow_mut().extend(
                        suites
                            .iter()
                            .filter(|s| *s != crate::suites::REGRESSION_SUITE)
                            .cloned(),
                    );
                }
                r.green
            };
            // What the page shows of a promote: the fold round, the commits chased, the step.
            let mut chase = Chase {
                prev: asm.base_tip.clone(),
                ..Default::default()
            };
            let mut reverify = |moved: &[String]| -> bool {
                let counted = moved.iter().any(|f| union_fp.files.contains(f));
                let tip = git::rev_parse(&p.path, &batch.base_ref()).unwrap_or_default();
                chase.note_move(&p.path, &tip, counted, crate::daemon::now_ms());
                crate::batch_progress::set_promote(
                    batch_id,
                    chase.promote("re-checking", crate::daemon::now_ms()),
                );
                self.note(
                    StepId::Promoting,
                    &format!("re-checking (fold {} of {})", chase.fold, self.cfg.max_fold),
                    Some((
                        u64::from(chase.fold),
                        u64::from(self.cfg.max_fold),
                        "folds",
                        false,
                    )),
                );
                let ok = verify_moved(moved);
                if ok {
                    crate::batch_progress::set_promote(
                        batch_id,
                        chase.promote("pushing", crate::daemon::now_ms()),
                    );
                }
                ok
            };
            crate::batch_progress::set_promote(batch_id, chase_start(crate::daemon::now_ms()));
            self.note(StepId::Promoting, "merging the base in", None);
            // A late press can arrive after the last suite or while waiting for promotion.
            if self.forced() || (force && self.forced_members().is_empty()) {
                self.yielded
                    .store(true, std::sync::atomic::Ordering::SeqCst);
                yield_batch!('outer);
            }
            if self.cfg.mode.uses_pr() && !force {
                let end = self.finish_pr(&batch, &int_wt);
                match end {
                    Err(e) => break Err(e),
                    Ok(PrEnd::Merged(c)) => {
                        commit = c;
                        landed_fix = round_fix.take();
                        *self.pr.lock().unwrap_or_else(|e| e.into_inner()) = None;
                        for t in &active {
                            landed.push(t.id);
                        }
                        self.defer_stopped(&landed);
                        break Ok(());
                    }
                    // Red after it was green, or a conflict with the moved base: assemble again.
                    Ok(PrEnd::Red) | Ok(PrEnd::Conflict) => continue 'outer,
                    Ok(PrEnd::BaseKeptMoving) => {
                        // Contention, not the change's fault: queue the tasks again.
                        for t in &active {
                            if !deferred.contains(&t.id) {
                                deferred.push(t.id);
                            }
                        }
                        base_busy = Some(base_busy_note(self.cfg.max_fold));
                        break Err(base_busy_note(self.cfg.max_fold));
                    }
                    Ok(PrEnd::ChangesRequested) | Ok(PrEnd::Closed(_)) => {
                        let why = match end_reason(&end) {
                            Some(w) => w,
                            None => "a reviewer asked for changes on the pull request".to_string(),
                        };
                        for t in active.drain(..) {
                            parked.push(Parked {
                                task: t.id,
                                reason: format!("batch #{batch_id}: {why}"),
                                feedback: format!("Your change was not merged: {why}."),
                                conflict: false,
                            });
                        }
                        break Err(why);
                    }
                }
            }
            // The repository lock is held only around git (the fold and the promote);
            // the re-verification between them runs with it released.
            let fin = self.over_network(|| {
                batch.finish_with(
                    &asm,
                    &|| Box::new(lock.lock().unwrap_or_else(|e| e.into_inner())),
                    &mut reverify,
                    &point,
                )
            });
            crate::batch_progress::clear_promote(batch_id);
            match fin {
                Err(e) => break Err(format!("landing failed: {e}")),
                Ok(Err(_)) if self.yielded.load(std::sync::atomic::Ordering::SeqCst) => {
                    yield_batch!('outer);
                }
                Ok(Err(_red)) => continue 'outer, // red after folding: assemble on the new base, blame properly
                Ok(Ok(Finish::Conflict(_))) => continue 'outer, // the conflict shows up as an ejection
                Ok(Ok(Finish::BaseKeptMoving)) => {
                    // Contention, not the change's fault: queue the tasks again.
                    for t in &active {
                        if !deferred.contains(&t.id) {
                            deferred.push(t.id);
                        }
                    }
                    base_busy = Some(base_busy_note(self.cfg.max_fold));
                    break Err(base_busy_note(self.cfg.max_fold));
                }
                Ok(Ok(Finish::Tampered {
                    expected,
                    found,
                    dirty,
                })) => {
                    // A suite did it, not necessarily a task: nobody is blamed, the owner sees it.
                    typed_fail = Some(false);
                    break Err(tampered_note(&expected, &found, &dirty));
                }
                Ok(Ok(Finish::LocalBaseCheckedOut(path))) => {
                    break Err(format!(
                    "the base branch is checked out at {}; use a remote, or the local-only mode",
                    path.display()
                ))
                }
                Ok(Ok(Finish::Promoted { commit: c, .. })) => {
                    // The batches stacked on exactly this commit may now count their results.
                    self.link.set_tip(Tip::Done(Some(c.clone())));
                    commit = c;
                    landed_fix = round_fix.take();
                    let tip = onto.lock().unwrap_or_else(|e| e.into_inner()).clone();
                    if !tip.is_empty() {
                        // After an early landing (#1396) this is the batch's second push:
                        // no one base takes it all back, so none is recorded.
                        let tip = if early_ids.is_empty() {
                            tip.as_str()
                        } else {
                            ""
                        };
                        let _ = d.store.set_batch_base(batch_id, tip);
                    }
                    for t in &active {
                        landed.push(t.id);
                    }
                    // Before the verdict: the post-land payment runs what Land now stopped.
                    self.defer_stopped(&landed);
                    let ids: Vec<u64> = active.iter().map(|t| t.id).collect();
                    self.owe_moved(&owed_moved.borrow(), &ids, &format!("batch #{batch_id}"));
                    break Ok(());
                }
            }
        };

        if d.is_shutting_down() && outcome.is_err() {
            return;
        }

        // Neither is a network that is not there (#1185): the batch's tasks wait in the queue,
        // what it ran is kept, and no batch starts until a fetch of the base works.
        let offline = self
            .offline
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        let mut outcome = outcome;
        let mut held = false;
        // The base kept moving under the batch (other batches landed meanwhile): nothing is
        // wrong with it. Its tasks are already queued again, so the batch ends as yielded, with
        // the reason in its note, not as failed. A task that was marked Land now keeps the mark.
        if let (true, Some(why)) = (outcome.is_err(), base_busy.take()) {
            held = true;
            keep_now = deferred.clone();
            note = format!("{why}; its tasks are back in the queue");
            outcome = Ok(());
        }
        if let (true, Some((why, wait))) = (outcome.is_err(), offline) {
            held = true;
            for t in &active {
                if !deferred.contains(&t.id)
                    && !landed.contains(&t.id)
                    && !parked.iter().any(|p| p.task == t.id)
                {
                    deferred.push(t.id);
                }
            }
            note = format!(
                "waiting for the network: {why}; its run results are kept for the next batch over the same base and task heads"
            );
            self.say(&format!(
                "waiting for the network (batch #{batch_id} is held; its results are kept)"
            ));
            d.landing.hold_network(self.pid, wait);
            outcome = Ok(());
        }

        // The environment gave no result (a runner that could not take the check, a node that
        // failed for its own reasons, git that did not answer): not the tasks' fault. They wait in
        // the queue, a condition says why, and the batch is tried again after a pause.
        let stopping = d.is_shutting_down()
            || self.yielded.load(std::sync::atomic::Ordering::SeqCst)
            || self.link.abandoned().is_some();
        if let Err(why) = &outcome {
            if !stopping && environment_failure(why) {
                held = true;
                for t in &active {
                    if !deferred.contains(&t.id)
                        && !landed.contains(&t.id)
                        && !parked.iter().any(|p| p.task == t.id)
                    {
                        deferred.push(t.id);
                    }
                }
                note = format!(
                    "waiting for the environment: {why}; its tasks are back in the queue, nobody is blamed"
                );
                self.say(&format!(
                    "waiting for the environment (batch #{batch_id} is held): {why}"
                ));
                d.landing.hold_environment(
                    self.pid,
                    d.cfg.env_retry.max(Duration::from_secs(1)),
                    &format!("batch #{batch_id} waits for the environment: {why}"),
                );
                outcome = Ok(());
            }
        }
        if outcome.is_ok() && !held {
            d.landing.clear(self.pid, ENV_HOLD_KEY);
        }

        // The owner abandoned the batch: whatever the stopped runs showed, nobody is blamed and
        // every member that has not landed queues again.
        if self.link.abandoned().is_some() {
            self.yielded
                .store(true, std::sync::atomic::Ordering::SeqCst);
            if outcome.is_err() {
                for t in &active {
                    if !deferred.contains(&t.id) && !landed.contains(&t.id) && !self.left(t.id) {
                        deferred.push(t.id);
                    }
                }
                outcome = Ok(());
            }
        }
        if outcome.is_err() && self.yielded.load(std::sync::atomic::Ordering::SeqCst) {
            for t in &active {
                if !deferred.contains(&t.id) && !landed.contains(&t.id) && !self.left(t.id) {
                    deferred.push(t.id);
                }
            }
            note = "stopped at a check boundary; its results are kept for the next batch over the same base and task heads".into();
            outcome = Ok(());
        }

        self.hunt.pause();
        // A refused push is not the change's fault: hold landing, charge no failure.
        let refused = match &outcome {
            Err(why) => crate::ssh_keys::hold_if_refused(d, &p.id, why),
            Ok(()) => false,
        };
        self.link.end();
        d.landing.lock().green_reuse.remove(&batch_id);
        d.landing.wake();
        if self.cfg.speculate > 0 && !force && !went_red && !commit.is_empty() {
            d.landing.note_outcome(self.pid, self.cfg.speculate, false);
        }
        let yielded = self.yielded.load(std::sync::atomic::Ordering::SeqCst);
        let abandoned = self.link.abandoned();
        let phase = match (&outcome, landed.is_empty(), parked.is_empty()) {
            _ if abandoned.is_some()
                && landed.is_empty()
                && parked.is_empty()
                && early_ids.is_empty() =>
            {
                "abandoned"
            }
            _ if (yielded || held) && landed.is_empty() && parked.is_empty() => "yielded",
            // What landed early is on the base however the rest of the batch ended (#1396).
            _ if !early_ids.is_empty() => "landed",
            // A batch that landed nothing is not "landed" (#2953).
            (Ok(()), false, _) => "landed",
            (Ok(()), true, true) => "parked",
            (Ok(()), true, false) => "parked",
            (Err(_), _, false) => "parked",
            (Err(_), _, true) => "failed",
        };
        let final_note = match &outcome {
            Err(w) => w.clone(),
            Ok(()) => note.clone(),
        };
        let final_note = if fix_notes.is_empty() {
            final_note
        } else {
            [final_note, fix_notes.join("; ")]
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join("; ")
        };
        let reused = self.reused.load(std::sync::atomic::Ordering::SeqCst);
        let final_note = if reused > 0 {
            format!("{final_note}; reused {reused} run result(s) from an earlier batch over the same base and task heads")
        } else {
            final_note
        };
        let final_note = match held_back_note(&held_back) {
            Some(n) if !final_note.contains(&n) => format!("{final_note}; {n}"),
            _ => final_note,
        };
        let final_note = if early_note.is_empty() || final_note.contains(&early_note) {
            final_note
        } else {
            format!("{early_note}; {final_note}")
        };
        // What the base check read stays in the note however the search ended (#3568).
        let final_note = if base_note.is_empty() || final_note.contains(&base_note) {
            final_note
        } else {
            // Ahead of the search's own account, which can be long enough to be cut.
            format!("{base_note}; {final_note}")
        };
        let final_note = if assemble_note.is_empty() || final_note.contains(&assemble_note) {
            final_note
        } else {
            format!("{assemble_note}; {final_note}")
        };
        let sub_notes = self
            .sub_notes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter(|n| !final_note.contains(n.as_str()))
            .cloned()
            .collect::<Vec<_>>();
        let final_note = if sub_notes.is_empty() {
            final_note
        } else {
            format!("{final_note}; {}", sub_notes.join("; "))
        };
        let final_note = match (&abandoned, phase) {
            (Some(why), "abandoned") => format!("abandoned by the owner: {why}"),
            _ => final_note,
        };
        let final_note = if force && !landed.is_empty() {
            format!("force: landed without verification; {final_note}")
        } else if self.kind == "solo" && !landed.is_empty() {
            format!("{LANDED_ALONE}; {final_note}")
        } else {
            final_note
        };
        let owed_after = self.kind != "solo"
            && (outcome.is_ok() || !early_ids.is_empty())
            && !commit.is_empty()
            && (!self
                .exit_left
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_empty()
                || !crate::exitcov::owed_scripts(&d.cfg.landing_dir(), &p.id).is_empty());
        let final_note = if owed_after {
            format!("{final_note}; {EXIT_OWED}")
        } else {
            final_note
        };
        // A finding of the pre-check that the build did not confirm: the members landed, so what
        // verified the batch built them, and the finding was false.
        let final_note = {
            let g = d.landing.lock();
            let said: Vec<String> = ids
                .iter()
                .filter(|i| landed.contains(i))
                .filter_map(|i| {
                    g.semantic_pending
                        .get(&TaskId(*i))
                        .and_then(|f| f.first())
                        .map(|f| format!("#{i}: {f}"))
                })
                .collect();
            if said.is_empty() {
                final_note
            } else {
                let m = format!(
                    "semantic finding not confirmed by the build: {}",
                    said.join("; ")
                );
                if final_note.is_empty() {
                    m
                } else {
                    format!("{final_note}; {m}")
                }
            }
        };
        let used_now: Vec<u64> = ids
            .iter()
            .filter(|i| !landed.contains(i) && !keep_now.contains(i))
            .filter(|i| {
                matches!(
                    d.store.landing_flag(**i).ok().flatten().as_deref(),
                    Some("now" | crate::suites::LAND_NOW_RUNNING)
                )
            })
            .copied()
            .collect();
        let final_note = used_now.iter().fold(final_note, |n, t| {
            let m = format!("Land now on #{t} used; it goes back to the ordinary queue");
            if n.is_empty() {
                m
            } else {
                format!("{n}; {m}")
            }
        });
        // What the owner let past its tests is run on the new tip (#3567). A solo landing's
        // post-land run below runs what it owes.
        let unchecked = if self.kind != "solo"
            && (outcome.is_ok() || !early_ids.is_empty())
            && !commit.is_empty()
        {
            crate::postland_untested::untested(d, &landed)
        } else {
            vec![]
        };
        let final_note = if unchecked.is_empty() {
            final_note
        } else {
            format!(
                "{final_note}; {}",
                crate::postland_untested::queued_note(&unchecked)
            )
        };
        self.record(
            batch_id,
            phase,
            &landed,
            &parked,
            &final_note,
            &commit,
            // Not finished yet: a takeover waits for a batch until every member has its
            // verdict (#2597), so `finished_at` is set after them, below.
            false,
        );
        if phase == "landed" && !commit.is_empty() {
            self.record_forced_whole(&commit);
        }
        self.clean_outside();
        // The integration branch was disposable.
        {
            let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
            if int_wt.join(".git").exists() {
                if let Err(e) = git::run(&int_wt, &["checkout", "--detach", "--quiet"]) {
                    tracing::warn!("detaching {}: {e}", int_wt.display());
                }
            }
            if let Err(e) = git::run(&p.path, &["branch", "-D", &int_branch]) {
                tracing::warn!("deleting {int_branch}: {e}");
            }
        }
        // -- the verdicts
        let was_ok = outcome.is_ok();
        let all_ids: Vec<u64> = ids.clone();
        // Land now is for this batch: a task it did not land goes back to the ordinary queue.
        for id in all_ids
            .iter()
            .filter(|i| !landed.contains(i) && !keep_now.contains(i))
        {
            // A mark is for one batch: `now` too is cleared, so the task is not batched alone
            // again and again (#2953).
            let flag = d.store.landing_flag(*id).ok().flatten();
            if matches!(
                flag.as_deref(),
                Some("now" | crate::suites::LAND_NOW_RUNNING)
            ) {
                let _ = d.store.clear_landing_flag(*id);
            }
        }
        match &outcome {
            Ok(()) => {
                // The freeze's own fix task landed, as already landed too, where nothing reached
                // `batch_verified`: the freeze it was filed for is over.
                if let Some(fix) = freeze_fix_of(&d.store, &p.id) {
                    if all_ids.contains(&fix)
                        && !parked.iter().any(|x| x.task == fix)
                        && !deferred.contains(&fix)
                    {
                        let _ = d.store.clear_freeze(&p.id);
                        d.landing.clear(self.pid, "redbase");
                    }
                }
                for id in &all_ids {
                    if delivered.contains(id) || deferred.contains(id) {
                        continue;
                    }
                    if landed.contains(id) {
                        let _ = d.store.clear_landing_flag(*id);
                        deliver(
                            d,
                            TaskId(*id),
                            landed_fix.as_ref().map_or(Verdict::Landed, |head| {
                                Verdict::FixedForward(head.clone())
                            }),
                        );
                    } else if let Some(pk) = parked.iter().find(|x| x.task == *id) {
                        deliver(d, TaskId(*id), pk.verdict());
                    }
                }
            }
            Err(why) => {
                for id in &all_ids {
                    if delivered.contains(id) || deferred.contains(id) {
                        continue;
                    }
                    if let Some(pk) = parked.iter().find(|x| x.task == *id) {
                        deliver(d, TaskId(*id), pk.verdict());
                    } else if landed.contains(id) {
                        deliver(
                            d,
                            TaskId(*id),
                            landed_fix.as_ref().map_or(Verdict::Landed, |head| {
                                Verdict::FixedForward(head.clone())
                            }),
                        );
                    } else if refused {
                        deliver(d, TaskId(*id), Verdict::Held);
                    } else {
                        let v = match typed_fail {
                            Some(true) => Verdict::BaseRed(why.clone()),
                            Some(false) => Verdict::Tampered(why.clone()),
                            None => Verdict::Failed(why.clone()),
                        };
                        deliver(d, TaskId(*id), v);
                    }
                }
            }
        }
        // The deferred tasks did nothing wrong: they go back in the queue as they were, to
        // be assembled in the next batch, first if their mate did not land.
        if !deferred.is_empty() {
            {
                let mut g = d.landing.lock();
                for id in &deferred {
                    g.owed.remove(&TaskId(*id));
                    if let Some(w) = self.waits.iter().find(|w| w.task.0 == *id) {
                        let q = g.waiting.entry(self.pid).or_default();
                        q.retain(|x| x.task != w.task);
                        q.push(w.clone());
                    }
                }
            }
            d.landing.wake();
            // A deferred task is waiting in the landing queue, not landing: its line says so,
            // with its place, and the batch stops reporting on it (#2611).
            for id in &deferred {
                let Some(w) = self.waits.iter().find(|w| w.task.0 == *id) else {
                    continue;
                };
                self.deferred_runs
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push(w.run);
                let why = deferred_why
                    .get(id)
                    .cloned()
                    .unwrap_or_else(|| "the batch ended before it landed".to_string());
                let msg = deferred_message(batch_id, &why, d.landing.queue_place(TaskId(*id)));
                d.progress_report(w.run, |p, now| p.set_message(&msg, now));
            }
        }
        // Every member has its verdict: now the batch reads finished (#2597).
        self.gate_before_finish();
        self.record(
            batch_id,
            phase,
            &landed,
            &parked,
            &final_note,
            &commit,
            true,
        );
        if !unchecked.is_empty() {
            // The parent is the base as the batch found it; a batch taken up again after its
            // push finds its own commit there.
            let parent = if started_tip.is_empty() || started_tip == commit {
                format!("{commit}^1")
            } else {
                started_tip
            };
            crate::postland_untested::enqueue(d, self.pid, batch_id, &parent, &commit, unchecked);
        }
        // What landed early is on the base however the rest of the batch ended (#1396).
        if (was_ok || !early_ids.is_empty()) && !commit.is_empty() {
            // One call: a landing may leave the coverage map stale; it asks for a refresh then.
            crate::covmap::after_landing(&self.d, self.pid);
            let left: Vec<String> = std::mem::take(
                &mut *self.exit_left.lock().unwrap_or_else(|e| e.into_inner()),
            )
            .into_iter()
            .collect();
            crate::exitcov::update_owed_scripts(&d.cfg.landing_dir(), &p.id, &left, &[]);
            if self.kind == "solo" && !landed.is_empty() {
                // The slot is given back first: the next landing must not wait for a run that
                // takes as long as a batch's suites.
                self.release_slot();
                self.post_land_after(batch_id, &commit, &def, &log_dir);
            } else {
                // A batch that landed under `verify = "after"` ran every tier on a tree that
                // had the base in it: a green one proves the base as a post-land run does.
                if self.cfg.verify == config::Verify::After
                    && was_ok
                    && !landed.is_empty()
                    && d.landing.lift_post_land_hold(self.pid)
                {
                    let _ = d.store.clear_postland_hold(&p.id);
                    tracing::info!(project = %p.id, "a verified batch landed: admissions resume");
                    d.poke();
                }
                if let Some(end) = self.post_land(batch_id, &commit, &def, &log_dir) {
                    // A run owed after it records its own outcome and ends the step.
                    let ids = [batch_id];
                    record_post_land(d, &p.id, &ids, &commit, "tier", &end, now_ms());
                }
                if owed_after {
                    self.release_slot();
                    self.post_land_after(batch_id, &commit, &def, &log_dir);
                }
            }
        }
    }

    fn definition_impact(
        &self,
        repo: &Path,
        paths: Option<Vec<String>>,
        base: &str,
        head: &str,
    ) -> Impact {
        if !definition_selection::has_definition(paths.as_deref()) {
            return Impact::paths(paths);
        }
        let project = self.project();
        let caps = self.d.caps_for(project);
        let mut impact = Impact::between(repo, paths, base, head, &caps);
        impact.require_approval(|change| {
            change.reasons.is_empty()
                || definition_selection::approved_assembly(
                    &self.d,
                    project,
                    &self.member_tasks,
                    head,
                    &caps,
                    change,
                )
        });
        impact
    }

    fn worktree_impact(&self, wt: &Path, base: &str, paths: Option<Vec<String>>) -> Impact {
        if !definition_selection::has_definition(paths.as_deref()) {
            return Impact::paths(paths);
        }
        let head = git::rev_parse(wt, "HEAD").unwrap_or_default();
        self.definition_impact(wt, paths, base, &head)
    }

    /// The suites to run over this assembly's union diff: the batch tier's and the clients
    /// tier's (#2234), selected by what changed, then the `exit` tier's (decision 2161) unless the
    /// union is docs only. A clients suite the union does not pick is not
    /// run (`clients_not_selected` names it in the batch's note).
    fn suites_for(
        &self,
        def: &mason_definition::Definition,
        batch: &Batch,
        a: &Assembled,
    ) -> Vec<String> {
        let mut tier: Vec<String> = self.cfg.batch_suites().unwrap_or_default().to_vec();
        for s in self.cfg.clients_suites().unwrap_or_default() {
            if !tier.contains(s) {
                tier.push(s.clone());
            }
        }
        let paths = definition_selection::paths_between(batch.int_wt, &a.base_tip, &a.head);
        let impact = self.definition_impact(batch.int_wt, paths.clone(), &a.base_tip, &a.head);
        if let Some(change) = impact.change() {
            for name in change.suites.keys() {
                if !tier.contains(name)
                    && (def.testing.suite(name).is_some() || change.replacements.contains_key(name))
                {
                    tier.push(name.clone());
                }
            }
        }
        let mut picked = impact.names(&def.testing.impact, tier);
        let exit = self.cfg.exit_suites().unwrap_or_default();
        let exit_paths =
            paths.unwrap_or_else(|| vec![mason_definition::definition_change::PATH.to_owned()]);
        crate::suites::add_exit_tier(&mut picked, exit, &exit_paths, |n| {
            def.testing.suite(n).is_some()
        });
        picked
    }

    /// The clients tier's suites (#2234) that `suites` (the batch's selection) leaves out, as
    /// notes for the batch: "swift-clients: not selected for this batch".
    fn clients_not_selected(&self, suites: &[String]) -> Vec<String> {
        self.cfg
            .clients_suites()
            .unwrap_or_default()
            .iter()
            .filter(|s| !suites.contains(s))
            .map(|s| format!("{s}: not selected for this batch"))
            .collect()
    }

    /// The local suites that cover every failed CI job (`[ci.local]`), or `None` when any
    /// failed job has no mapping (or maps to a suite the project does not define): that red
    /// is searched for through CI, as before.
    fn local_suites(
        &self,
        def: &mason_definition::Definition,
        failed: &BTreeSet<String>,
    ) -> Option<Vec<String>> {
        if failed.is_empty() {
            return None;
        }
        let mut out: Vec<String> = vec![];
        for job in failed {
            let suites = self.cfg.ci_local.get(job)?;
            for s in suites {
                def.testing.suite(s)?;
                if !out.contains(s) {
                    out.push(s.clone());
                }
            }
        }
        Some(out)
    }

    /// A red re-test whose failing tests are all in the known-red ledger is green for the
    /// batch (s281). A timeout, a red with no readable test names, or any test that is not in
    /// the ledger stays red (and is bisected as before).
    fn known_red_only(
        &self,
        def: &mason_definition::Definition,
        log_dir: &Path,
        o: &crate::hostedcheck::CheckOutcome,
        batch_id: u64,
    ) -> bool {
        if o.timed_out {
            return false;
        }
        let step = def
            .steps
            .iter()
            .find(|s| s.kind == mason_definition::StepType::Test)
            .map_or("test", |s| s.name.as_str());
        let Ok(text) = std::fs::read_to_string(log_dir.join(format!("{}.log", o.id))) else {
            return false;
        };
        let failing = crate::rerun::failing_names(&text);
        let errors: Vec<(String, String)> = failing
            .iter()
            .map(|t| (t.clone(), crate::suites::libtest_error(&text, t)))
            .collect();
        let mut known = crate::knownred::excusing(
            crate::knownred::known_at(&self.d.store, step, ""),
            &errors,
        );
        // Not excused for what a member was filed to fix (s3748).
        let members: Vec<u64> = self.member_tasks.iter().map(|t| t.0).collect();
        let own = crate::autoquarantine::fixed_by(&self.d.store, step, &members, now_ms());
        known.retain(|k| !own.contains(&k.test));
        if !crate::knownred::all_known(&failing, &known) {
            return false;
        }
        let (_, hit) = crate::knownred::split(&failing, &known);
        tracing::warn!(
            batch = batch_id,
            "the re-test is red only in known-red tests (green for the batch): {}",
            crate::knownred::lines(&hit).join("; ")
        );
        true
    }

    fn legacy_cmd(&self, def: &mason_definition::Definition) -> Option<crate::jobs::TestCommands> {
        crate::jobs::test_commands(&self.d, def, self.pid, None)
    }

    /// Run the named suites over the worktree, locally: names that are not suites (CI job
    /// names) have nothing to run and are left out. No CI.
    fn run_local(
        &self,
        def: &mason_definition::Definition,
        suites: &[String],
        wt: &Path,
        base: &str,
        log_dir: &Path,
        prefix: &str,
    ) -> crate::suites::OverRun {
        self.run_local_with_base_excuses(def, suites, wt, base, log_dir, prefix, true)
    }

    #[allow(clippy::too_many_arguments)]
    fn run_local_with_base_excuses(
        &self,
        def: &mason_definition::Definition,
        suites: &[String],
        wt: &Path,
        base: &str,
        log_dir: &Path,
        prefix: &str,
        base_excuses: bool,
    ) -> crate::suites::OverRun {
        let green = || crate::suites::OverRun {
            green: true,
            failed: BTreeSet::new(),
            notes: vec![],
            failing: Default::default(),
            ..Default::default()
        };
        let paths = definition_selection::paths_between(wt, base, "HEAD");
        let impact = self.worktree_impact(wt, base, paths.clone());
        let scoped = impact.view(def);
        let def = scoped.as_ref().unwrap_or(def);
        // Names that are not suites (CI job names) have nothing to run locally.
        let local: Vec<String> = suites
            .iter()
            .filter(|s| {
                def.testing.suite(s).is_some()
                    || self.cfg.batch_suites().is_some_and(|t| t.contains(s))
            })
            .cloned()
            .collect();
        let (local, stopped) = self.without_stopped(def, local);
        if !local.is_empty() {
            self.step(StepId::Suites);
        }
        let mut notes = stopped;
        notes.extend(impact.note());
        // The batch tier's narrowed selection, when `narrow = true` and the full test stands behind it.
        let mut sized: Vec<crate::batch_progress::SuitePlan> = vec![];
        let mut not_run = vec![];
        self.forced_run
            .store(false, std::sync::atomic::Ordering::SeqCst);
        let mut reasons = BTreeMap::new();
        // The widest testing level of the batch's members (#3303): `full` runs the tier whole,
        // `none` and `smoke` run lint, build and the smoke set. A batch none of whose members
        // filed a level is selected as before.
        let level = self.batch_level(wt, base, paths.as_deref());
        // A batch of red fixes runs lint, the build, its red checks and what the change selects;
        // the rest is owed (only on the selected-as-usual path: a filed level above it rules).
        let light = if level.as_ref().is_none_or(|e| e.level == mason_core::testing_level::TestingLevel::Medium) {
            self.red_fix_light(paths.as_deref(), &mut notes)
        } else {
            None
        };
        self.red_light
            .store(light.is_some(), std::sync::atomic::Ordering::SeqCst);
        let mut fitted = None;
        let (narrowed, forced, narrowed_exit) = match level.as_ref().map(|e| e.level) {
            Some(mason_core::testing_level::TestingLevel::Full) => {
                notes.push(level.as_ref().map(|e| e.line()).unwrap_or_default());
                // Level `full` runs the batch tier whole; the exit tier is still fitted (#3553).
                let narrowed_exit = self.narrow_exit_tier(
                    def, &local, wt, base, &impact, true, &mut notes, &mut not_run, &mut fitted,
                );
                (None, false, narrowed_exit)
            }
            Some(lv) if lv < mason_core::testing_level::TestingLevel::Medium => {
                notes.push(level.as_ref().map(|e| e.line()).unwrap_or_default());
                let out = self.level_def(def, &local, &impact, lv, wt, &mut notes, &mut not_run);
                (out, false, None)
            }
            _ => {
                let narrowed = self.narrowed_def(
                    def,
                    &local,
                    wt,
                    base,
                    &impact,
                    &mut notes,
                    &mut not_run,
                    &mut sized,
                    &mut reasons,
                );
                let forced = self.forced_run.load(std::sync::atomic::Ordering::SeqCst);
                let narrowed_exit = self.narrow_exit_tier(
                    narrowed.as_ref().unwrap_or(def),
                    &local,
                    wt,
                    base,
                    &impact,
                    false,
                    &mut notes,
                    &mut not_run,
                    &mut fitted,
                );
                (narrowed, forced, narrowed_exit)
            }
        };
        let narrowed = narrowed_exit.or(narrowed);
        if let Some(checks) = &light {
            // The exit suite a member's red names runs even with no script of the batch's to
            // select it (as selected: it was not replaced by a narrowed copy).
            let exit = self.cfg.exit_suites().unwrap_or_default();
            let kept: Vec<String> = not_run
                .iter()
                .filter(|s| checks.contains(s) && exit.contains(s))
                .cloned()
                .collect();
            if !kept.is_empty() {
                not_run.retain(|s| !kept.contains(s));
                notes.push(format!(
                    "red-fix batch: {} runs because a member's red names it",
                    kept.join(", ")
                ));
            }
        }
        let local: Vec<String> = local.into_iter().filter(|s| !not_run.contains(s)).collect();
        let reuse = base_excuses && narrowed.is_none();
        let def = narrowed.as_ref().unwrap_or(def);
        self.plan_step_suites(StepId::Suites, &local, |n| self.tier_name(n));
        if local.is_empty() {
            let mut g = green();
            g.notes = notes;
            g
        } else {
            // Only the suites that run on this machine take its slots; one bound for GitHub takes
            // them if it comes back here (s943).
            let (_lease, cover) = match self.hold_suites(def, &local, true) {
                Ok(l) => l,
                Err(e) if e == crate::remote::OWNER_STOPPED => {
                    return self.stopped_over(&local, notes);
                }
                Err(e) => {
                    self.fail_service(e.clone());
                    return crate::suites::OverRun {
                        green: false,
                        failed: BTreeSet::new(),
                        notes: vec![e],
                        failing: Default::default(),
                        ..Default::default()
                    };
                }
            };
            let n = self.runs.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            // For the batch header's expected totals only (s1444, #2258): a suite landing did not
            // narrow runs whole.
            let plans: Vec<crate::batch_progress::SuitePlan> = local
                .iter()
                .map(|name| {
                    sized.iter().find(|p| p.suite == *name).cloned().unwrap_or(
                        crate::batch_progress::SuitePlan {
                            suite: name.clone(),
                            whole: true,
                            expected: None,
                        },
                    )
                })
                .collect();
            let round = format!("{prefix}-{n}");
            crate::batch_progress::note_run(&self.d.store, &round, &plans);
            for plan in &plans {
                let name = &plan.suite;
                let narrowed = def.testing.suite(name).is_some_and(|s| s.narrowed);
                let mut reason = reasons.remove(name).unwrap_or_else(|| {
                    if narrowed && self.cfg.exit_suites().is_some_and(|t| t.contains(name)) {
                        "changed or previously red exit scripts".into()
                    } else if narrowed {
                        "re-check after a split".into()
                    } else {
                        "whole suite configured".into()
                    }
                });
                let definition = mason_definition::definition_change::PATH;
                let path = if let Some(why) = impact.why(name) {
                    reason = why;
                    Some(definition)
                } else if !narrowed
                    && !forced
                    && impact.changed_definition()
                    && impact.change().is_none()
                {
                    reason = impact.note().unwrap_or_default();
                    Some(definition)
                } else {
                    paths
                        .as_deref()
                        .unwrap_or_default()
                        .iter()
                        .find(|p| reason == format!("`{p}` changed"))
                        .map(String::as_str)
                };
                if let Some(path) = path {
                    let owners = self
                        .member_tasks
                        .iter()
                        .filter(|t| self.fps.get(&t.0).is_some_and(|fp| fp.files.contains(path)))
                        .map(|t| format!("#{}", t.0))
                        .collect::<Vec<_>>();
                    let by = if owners.is_empty() {
                        String::new()
                    } else {
                        format!(" ({})", owners.join(", "))
                    };
                    let detail = if path == definition {
                        format!("; {reason}")
                    } else {
                        String::new()
                    };
                    reason = format!("{path} changed{by}{detail}");
                }
                crate::batch_suite::plan(
                    &self.d.store,
                    &self.project().id,
                    &round,
                    name,
                    narrowed,
                    plan.expected,
                    reason,
                );
            }
            let stop = std::sync::atomic::AtomicBool::new(false);
            let mut r = std::thread::scope(|sc| {
                sc.spawn(|| self.mirror(&stop));
                let r = crate::suites::run_over(
                    &self.d,
                    self.project(),
                    def,
                    &local,
                    wt,
                    base,
                    log_dir,
                    &format!("{prefix}-{n}"),
                    self.sink(),
                    base_excuses,
                    &self.members(def),
                    reuse,
                    // What the batch's lease holds: a suite it holds slots for that falls back
                    // from GitHub runs under it (s911); any other takes its own (s943).
                    &cover,
                    Some(&impact),
                );
                stop.store(true, std::sync::atomic::Ordering::SeqCst);
                r
            });
            self.point("suites_finished");
            r.notes.splice(0..0, notes);
            if let Some(fit) = &fitted {
                self.owe_cut_at_landing(&mut r, fit);
            }
            self.heed_network(&r);
            if forced {
                // What passed whole over this tree; written only once the batch has landed.
                let whole: BTreeMap<String, Vec<String>> = r
                    .passed
                    .iter()
                    .filter(|(k, _)| {
                        self.cfg.batch_suites().is_some_and(|t| t.contains(k))
                            || self.cfg.clients_suites().is_some_and(|t| t.contains(k))
                    })
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect();
                self.whole_pending
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .saw_run(r.green, &whole);
                // A whole run that reached its verdict covers the batch's other runs over this
                // base; one that was cut off, stopped or could not build does not.
                if let Some(c) = crate::whole_every::Cover::of(&r, base, prefix) {
                    *self.whole_cover.lock().unwrap_or_else(|e| e.into_inner()) = Some(c);
                }
            }
            r
        }
    }

    /// The definition with the `exit` tier's suites narrowed to the scripts of `wt` against `base`
    /// (decisions 2200, 2809 and 3456): the ones the diff adds or edits, then the ones red for a
    /// member in its last round and the coverage map's picks, as far as the tier's budget goes.
    /// What the map selects and does not fit, or with no fresh map every other script, is kept in
    /// `exit_left` for the post-land run. Never "every script", whatever the testing level or the
    /// definition change. A suite with no script is left out (`not_run`) with a note. `None` when
    /// no exit suite is in `local` or the diff cannot be read (they then run as before). A bisect
    /// or split step reaches this with its own part's tree. An exit suite that is not the exit
    /// runner cannot be fitted: with `full`, or a change to its definition, it runs whole.
    #[allow(clippy::too_many_arguments)]
    fn narrow_exit_tier(
        &self,
        def: &mason_definition::Definition,
        local: &[String],
        wt: &Path,
        base: &str,
        impact: &Impact,
        full: bool,
        notes: &mut Vec<String>,
        not_run: &mut Vec<String>,
        fitted: &mut Option<FittedExit>,
    ) -> Option<mason_definition::Definition> {
        let exit = self.cfg.exit_suites()?;
        let runner = |s: &str| {
            def.testing
                .suite(s)
                .is_some_and(crate::suites::is_exit_runner)
        };
        let names: Vec<&String> = local
            .iter()
            .filter(|s| exit.contains(s) && (runner(s) || (!full && !impact.whole(s))))
            .collect();
        if names.is_empty() {
            return None;
        }
        let diff = match mason_landing::git::run(wt, &["diff", "--name-only", base, "HEAD"]) {
            Ok(d) => d,
            Err(e) => {
                notes.push(format!(
                    "exit scripts: the batch's diff is unreadable ({e}); they run as selected"
                ));
                return None;
            }
        };
        let paths: Vec<String> = diff
            .lines()
            .filter(|l| !l.is_empty())
            .map(String::from)
            .collect();
        let own = crate::greenreuse::own_exit_scripts(wt, &paths);
        let mut red_names: Vec<String> = vec![];
        for t in &self.member_tasks {
            red_names.extend(crate::greenreuse::check_exit_red(&self.d.task_dir(*t)));
        }
        // A script that only ran out of time was not red.
        red_names.retain(|n| crate::exhausted::ran(n));
        let red = crate::greenreuse::exit_paths_of(wt, &red_names);
        let picks = !self.red_light.load(std::sync::atomic::Ordering::SeqCst);
        if !picks {
            notes.push(
                "exit scripts: red-fix batch: the batch's own and red scripts only, \
                 no coverage-map picks"
                    .to_string(),
            );
        }
        let fit = Self::fit_exit(wt, base, &paths, &own, &red, picks, notes);
        notes.push(format!(
            "exit scripts: {} to run at landing, {} owed to the post-land run",
            fit.run.len(),
            fit.left.len()
        ));
        self.exit_left
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .extend(fit.left.iter().cloned());
        let list = fit.run;
        let mut out = def.clone();
        let mut any = false;
        let mut runners = vec![];
        for name in names {
            let Some(suite) = def.testing.suite(name) else {
                continue;
            };
            match crate::suites::narrow_exit_for_landing(suite, &list) {
                Ok((s, note)) => {
                    if let Some(slot) = out.testing.suites.iter_mut().find(|x| x.name == *name) {
                        *slot = s;
                        any = true;
                        notes.push(note);
                        if runner(name) {
                            runners.push(name.clone());
                        }
                    }
                }
                Err(note) => {
                    notes.push(note);
                    not_run.push(name.clone());
                    any = true;
                }
            }
        }
        *fitted = Some(FittedExit {
            suites: runners,
            list,
            own,
        });
        // A suite left out counts as a change too, so the run does not reuse a whole-suite green.
        any.then_some(out)
    }

    /// [`crate::exitcov::landing_fit`] for the tree in `wt`. With no fresh map, or one that
    /// cannot be applied to the change, only the batch's own and red scripts run.
    fn fit_exit(
        wt: &Path,
        base: &str,
        paths: &[String],
        own: &[String],
        red: &[String],
        picks: bool,
        notes: &mut Vec<String>,
    ) -> crate::exitcov::LandingFit {
        let selection = || -> Result<crate::exitcov::Selection, String> {
            let map = crate::exitcov::load_fresh(crate::exitcov::now_secs())
                .ok_or("no exit-coverage map newer than 7 days")?;
            let git = |args: &[&str], stdin: Option<&[u8]>| {
                crate::exitcov::git_in_dir(wt, args, stdin)
            };
            Ok(crate::exitcov::decide(&git, Some(&map), base, "HEAD", Some(paths))?.0)
        };
        let sel = match selection() {
            Ok(s) => Some(s),
            Err(why) => {
                notes.push(format!("exit scripts: own scripts only ({why})"));
                None
            }
        };
        let read = |p: &str| std::fs::read_to_string(wt.join(p)).ok();
        crate::exitcov::landing_fit(
            own,
            red,
            sel.as_ref(),
            picks,
            &crate::greenreuse::runnable_exit_scripts(wt),
            &|p| read(p).is_some_and(|t| crate::exitcov::is_cargo_only(&t)),
            &crate::exitcov_job::weights(&|p| read(p)),
            &crate::exitcov::failure_counts(&|p| read(p)),
            crate::exitcov::LANDING_BUDGET_S,
        )
    }

    /// A landing exit run that is red only because scripts were cut (not one of them ran and
    /// failed, and each of the batch's own ran) does not hold the batch: they are owed to the
    /// post-land run. Scripts cut beside a real red are owed too.
    fn owe_cut_at_landing(&self, r: &mut crate::suites::OverRun, fit: &FittedExit) {
        let mut waived = false;
        for name in &fit.suites {
            if !r.failed.contains(name) {
                continue;
            }
            let failing = r.failing.get(name).cloned().unwrap_or_default();
            let ids = crate::exitcov::not_run_ids(&failing);
            let cut = fit
                .list
                .iter()
                .filter(|p| ids.contains(crate::exitcov::script_id(p)))
                .cloned();
            self.exit_left
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .extend(cut);
            if let Some(cut) = crate::exitcov::cut_only(&failing, &fit.list, &fit.own) {
                r.failed.remove(name);
                r.failing.remove(name);
                r.unfinished.remove(name);
                r.timed_out.remove(name);
                r.notes.push(format!(
                    "{name}: {} script(s) were not run (out of time), none that ran failed: \
                     owed to the post-land run",
                    cut.len()
                ));
                waived = true;
            }
        }
        if waived && r.failed.is_empty() && r.network.is_none() {
            r.green = true;
        }
    }

    /// The batch landed at `commit`: if its tier ran whole because `whole_every` was due, record
    /// the run as a full test with trigger `batch` and lift what it proved (#2388).
    fn record_forced_whole(&self, commit: &str) {
        let Some(why) = self
            .forced_why
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        else {
            return;
        };
        let pending =
            std::mem::take(&mut *self.whole_pending.lock().unwrap_or_else(|e| e.into_inner()));
        // A forced batch whose last whole run was not green proved nothing to record.
        if !pending.held() {
            return;
        }
        let lifted = crate::whole_every::record_landed(
            &self.d,
            self.project(),
            commit,
            pending,
            &format!("forced whole batch: {why}"),
        );
        for t in lifted {
            tracing::info!("known-red entry lifted by the forced whole batch: {t}");
        }
    }

    /// The round whose finished forced whole run covers runs over `base` (same base tip only).
    fn whole_covered_by(&self, base: &str) -> Option<String> {
        let g = self.whole_cover.lock().unwrap_or_else(|e| e.into_inner());
        crate::whole_every::Cover::round_for(g.as_ref(), base)
    }

    /// Why a run over `base` is forced whole (`whole_every`), unless a whole run of this batch
    /// over the same base already finished.
    fn forced_reason_over(&self, base: &str) -> Option<String> {
        // A batch of red fixes is not made to wait for a whole run (its debt is owed instead).
        if self.red_light.load(std::sync::atomic::Ordering::SeqCst)
            || self.whole_covered_by(base).is_some()
        {
            return None;
        }
        crate::whole_every::forced_reason(
            &self.d,
            self.project(),
            &self.cfg,
            crate::daemon::now_ms(),
        )
    }

    /// `narrow` or `whole`, for the keys that keep a red result: they prove different things.
    fn narrow_tag(&self) -> &'static str {
        // A forced whole run (#2388) must not reuse a narrowed result kept under the same key.
        let tip = git::rev_parse(&self.project().path, &self.project().base_ref()).ok();
        let forced = self
            .forced_reason_over(tip.as_deref().unwrap_or(""))
            .is_some();
        if self.cfg.narrows() && !forced {
            "narrow"
        } else {
            "whole"
        }
    }

    /// The checks the members' reds name when the batch is made only of red fixes and may run
    /// less than the full set; `None` when it may not (a note says why when it is a red-fix
    /// batch that runs whole). The full test is owed for each member as for a lower testing level.
    fn red_fix_light(&self, paths: Option<&[String]>, notes: &mut Vec<String>) -> Option<Vec<String>> {
        let tasks: Vec<Task> = {
            let w = self.d.world().ok()?;
            self.member_tasks
                .iter()
                .filter_map(|t| w.tasks.get(t).cloned())
                .collect()
        };
        if tasks.is_empty() || !tasks.iter().all(crate::redfix::is_red_fix) {
            return None;
        }
        let overridden = self
            .member_tasks
            .iter()
            .any(|t| crate::suites::testing_of(&self.d, t.0).exact);
        let extra: Vec<String> = self
            .project()
            .self_cfg
            .as_ref()
            .map(|c| c.protect.clone())
            .unwrap_or_default();
        if let Err(why) = crate::redfix::light_batch(true, overridden, paths, &extra) {
            notes.push(format!("red-fix batch: runs the full set: {why}"));
            return None;
        }
        let checks = crate::redfix::checks_of(tasks.iter().map(|t| t.body.as_str()));
        notes.push(format!(
            "red-fix batch: runs lint, the build, the red check(s) ({}) and what the change selects; \
             the rest of the full test is owed as a debt",
            if checks.is_empty() { "none named".to_string() } else { checks.join(", ") }
        ));
        for t in &self.member_tasks {
            let _ = crate::suites::ensure_red_fix_debt(&self.d, *t, "selected tests only");
        }
        Some(checks)
    }

    /// The effective testing level of the batch: the widest of its members' (#3303). A member that
    /// filed no level counts as `medium` and is not widened, so a batch of such members is `None`
    /// here and selected as always. Members below `medium` get their debt for the full test.
    fn batch_level(&self, wt: &Path, base: &str, paths: Option<&[String]>) -> Option<crate::scope::Effective> {
        use mason_core::testing_level::TestingLevel as L;
        let union: Vec<String> = match paths {
            Some(p) => p.to_vec(),
            None => definition_selection::paths_between(wt, base, "HEAD").unwrap_or_default(),
        };
        let wants = crate::scope::wants_for(wt, &union);
        let members: Vec<_> = self
            .member_tasks
            .iter()
            .map(|t| crate::suites::testing_of(&self.d, t.0))
            .collect();
        let widest = crate::scope::widest_level(&members, &wants)?;
        // Landing never lands code that ran less than the full test without a debt for it.
        for (t, eff) in self
            .member_tasks
            .iter()
            .zip(crate::scope::member_levels(&members, &wants))
        {
            if eff.level < L::Medium || eff.forced.is_some() {
                let _ = crate::suites::ensure_level_debt(&self.d, *t, eff.level, eff.forced.as_deref());
            }
        }
        Some(widest)
    }

    /// The batch tier at testing level `none` or `smoke`: cargo suites run the smoke set (or
    /// nothing), the exit tier does not run, and the full test is owed as a debt.
    #[allow(clippy::too_many_arguments)]
    fn level_def(
        &self,
        def: &mason_definition::Definition,
        local: &[String],
        impact: &Impact,
        level: mason_core::testing_level::TestingLevel,
        wt: &Path,
        notes: &mut Vec<String>,
        not_run: &mut Vec<String>,
    ) -> Option<mason_definition::Definition> {
        let tier = self.cfg.batch_suites()?;
        let exit = self.cfg.exit_suites().unwrap_or_default();
        let mut out = def.clone();
        let mut any = false;
        for name in local
            .iter()
            .filter(|s| (tier.contains(s) || exit.contains(s)) && !impact.whole(s))
        {
            let Some(suite) = def.testing.suite(name) else {
                continue;
            };
            let smoke = level == mason_core::testing_level::TestingLevel::Smoke
                && !exit.contains(name)
                && suite.dev_command.is_some();
            if !smoke {
                notes.push(format!(
                    "{name}: not run at testing level {}; the full test is owed as a debt",
                    level.word()
                ));
                not_run.push(name.clone());
                continue;
            }
            match crate::suites::narrow_for_batch_smoke(suite, wt) {
                Ok((s, note, _)) => {
                    if let Some(slot) = out.testing.suites.iter_mut().find(|x| x.name == *name) {
                        *slot = s;
                        any = true;
                        notes.push(note);
                    }
                }
                Err(why) => notes.push(format!(
                    "{name}: testing level smoke, but the smoke set cannot be given ({why}); it runs as selected"
                )),
            }
        }
        any.then_some(out)
    }

    /// The definition with the batch tier's suites narrowed to the union diff of `wt` against
    /// `base` (s804), or `None` to run them whole: the tier does not narrow, the gate says whole
    /// (a note says why), or no suite of `local` narrows. A suite whose pick is everything stays
    /// whole, with the reason in a note. Every rung of the red ladder runs through here, so a
    /// bisect step narrows to the union of its own subset.
    #[allow(clippy::too_many_arguments)]
    fn narrowed_def(
        &self,
        def: &mason_definition::Definition,
        local: &[String],
        wt: &Path,
        base: &str,
        impact: &Impact,
        notes: &mut Vec<String>,
        not_run: &mut Vec<String>,
        sized: &mut Vec<crate::batch_progress::SuitePlan>,
        reasons: &mut BTreeMap<String, String>,
    ) -> Option<mason_definition::Definition> {
        let tier = self.cfg.batch_suites()?;
        // The re-check after a split (#2262): each tier suite runs its pick over what the parked
        // tasks changed, worked out before the run; one with nothing to run is left out (the red
        // tests run on their own after it).
        let delta = self
            .split_delta
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(delta) = delta {
            let mut out = def.clone();
            let mut any = false;
            for name in local
                .iter()
                .filter(|s| tier.contains(s) && !impact.whole(s))
            {
                match delta.get(name) {
                    Some(Some(s)) => {
                        if let Some(slot) = out.testing.suites.iter_mut().find(|x| x.name == *name)
                        {
                            *slot = s.clone();
                            any = true;
                        }
                    }
                    Some(None) => not_run.push(name.clone()),
                    None => {}
                }
            }
            return any.then_some(out);
        }
        // A due `whole_every` rule (#2388) runs the tier whole whatever the pick says, and
        // whatever the nightly's or the known-red record's state: being red is no reason to skip.
        if local.iter().any(|s| tier.contains(s)) {
            if let Some(round) = self.whole_covered_by(base) {
                if crate::whole_every::forced_reason(
                    &self.d,
                    self.project(),
                    &self.cfg,
                    crate::daemon::now_ms(),
                )
                .is_some()
                {
                    notes.push(crate::whole_every::covered_note(&round));
                }
            }
            if let Some(why) = self.forced_reason_over(base) {
                notes.push(format!("forced whole run: {why}"));
                for name in local.iter().filter(|s| tier.contains(s)) {
                    let rule = if why.contains("landings") {
                        ""
                    } else {
                        "max_age, "
                    };
                    reasons.insert(name.clone(), format!("whole_every: {rule}{why}"));
                }
                *self.forced_why.lock().unwrap_or_else(|e| e.into_inner()) = Some(why);
                self.forced_run
                    .store(true, std::sync::atomic::Ordering::SeqCst);
                return None;
            }
        }
        // Narrowing is driven by the changed files and the measured coverage alone; the last
        // full test's verdict and age play no part (the nightly files tickets for its reds).
        let extra: Vec<String> = vec![];
        let mut out = def.clone();
        let mut any = false;
        for name in local
            .iter()
            .filter(|s| tier.contains(s) && !impact.whole(s))
        {
            let Some(suite) = def.testing.suite(name) else {
                continue;
            };
            // The rerun of a cut-off run: the pick without what finished.
            let cut = self
                .cut_rest
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(name)
                .cloned();
            if let Some(cr) = cut {
                if let Some(slot) = out.testing.suites.iter_mut().find(|x| x.name == *name) {
                    *slot = cr.suite;
                    any = true;
                    reasons.insert(name.clone(), cr.note.clone());
                    notes.push(cr.note);
                    sized.push(crate::batch_progress::SuitePlan {
                        suite: name.clone(),
                        whole: false,
                        expected: crate::batch_progress::narrowed_expected(
                            &self.d.store,
                            &self.project().id,
                            &suite.name,
                            &cr.rest,
                        ),
                    });
                    continue;
                }
            }
            let medians = self
                .d
                .store
                .target_medians(&self.project().id, &suite.name)
                .ok();
            let mut explanation = String::new();
            match crate::suites::narrow_for_batch_paths(
                def,
                suite,
                wt,
                base,
                &extra,
                medians.as_ref(),
                impact.change().and(impact.paths.as_deref()),
                &mut explanation,
            ) {
                Ok((s, note, groups)) => {
                    // What each member's own green already proved leaves the pick (#3133).
                    let (s, note, groups) = match self
                        .cross_member_trim(def, suite, wt, base, &groups)
                    {
                        Some(t) if t.kept.is_empty() => {
                            notes.push(format!("{}; nothing is left to run", t.note(name, self.waits.len())));
                            not_run.push(name.clone());
                            continue;
                        }
                        Some(t) => {
                            match crate::suites::narrow_for_cut_rest(suite, &s, &t.kept, &[], medians.as_ref()) {
                                Ok(trimmed) => {
                                    let note = format!("{note}; {}", t.note(name, self.waits.len()));
                                    (trimmed, note, t.kept)
                                }
                                Err(_) => (s, note, groups),
                            }
                        }
                        None => (s, note, groups),
                    };
                    reasons.insert(name.clone(), explanation);
                    self.picks
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .insert(name.clone(), (s.clone(), groups.clone()));
                    if let Some(slot) = out.testing.suites.iter_mut().find(|x| x.name == *name) {
                        *slot = s;
                        any = true;
                        notes.push(note);
                        // About how many tests the pick runs, for the batch header (#2258).
                        sized.push(crate::batch_progress::SuitePlan {
                            suite: name.clone(),
                            whole: false,
                            expected: crate::batch_progress::narrowed_expected(
                                &self.d.store,
                                &self.project().id,
                                &suite.name,
                                &groups,
                            ),
                        });
                    }
                }
                Err(why) if why.starts_with(crate::suites::BATCH_NOT_RUN) => {
                    notes.push(why[crate::suites::BATCH_NOT_RUN.len()..].to_string());
                    not_run.push(name.clone());
                }
                Err(why) => {
                    notes.push(format!("{name}: the batch runs it whole because {why}"));
                    reasons.insert(name.clone(), why);
                }
            }
        }
        any.then_some(out)
    }

    /// The batch's pick for `suite` without the tests its members' own test steps ran green that
    /// no other member's change reaches (#3133, decision 2965). `None` when nothing can be left
    /// out: no fresh coverage map, no member with a green on its current head, or no test of the
    /// pick that qualifies.
    fn cross_member_trim(
        &self,
        def: &mason_definition::Definition,
        suite: &mason_testing::Suite,
        wt: &Path,
        base: &str,
        groups: &[String],
    ) -> Option<crate::cross_member::Trim> {
        if groups.is_empty() {
            return None;
        }
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let cov = crate::covmap::load_fresh(now)?;
        let hash = crate::suites::family_hash(def, suite);
        let tree_of = |rev: &str| -> Option<String> {
            git::run(wt, &["rev-parse", &format!("{rev}^{{tree}}")])
                .ok()
                .map(|t| t.trim().to_string())
        };
        let mut members = vec![];
        for w in &self.waits {
            let Some(f) = self.fps.get(&w.task.0) else {
                continue;
            };
            let mut m = crate::cross_member::Member {
                files: f.files.clone(),
                ..Default::default()
            };
            let green = self.d.store.last_task_step_green(w.task.0).ok().flatten();
            let from = self
                .d
                .store
                .last_task_step_green_base(w.task.0)
                .ok()
                .flatten()
                .filter(|b| !b.is_empty());
            if let (Some((gt, _)), Some(from), Some(head_tree)) = (green, from, tree_of(&w.head)) {
                if tree_of(&gt).as_deref() == Some(head_tree.as_str()) {
                    if let Some(drift) = definition_selection::paths_between(wt, &from, base) {
                        m.drift = drift.into_iter().collect();
                        m.greens = self
                            .d
                            .store
                            .credited_all(
                                &self.project().id,
                                &hash,
                                &gt,
                                crate::suites::GREEN_KIND,
                            )
                            .unwrap_or_default();
                    }
                }
            }
            members.push(m);
        }
        if members.iter().all(|m| m.greens.is_empty()) {
            return None;
        }
        let t = crate::cross_member::trim_pick(&cov, &members, groups);
        (t.skipped > 0).then_some(t)
    }

    /// What the rerun of a cut-off run needs to run, suite by suite (decision 2463): the batch's
    /// own pick without the groups whose every test executable finished green in the cut-off run,
    /// with the likely hang named and set apart. A suite whose log cannot say what finished is left
    /// out, and runs its whole pick again.
    fn plan_cut_rerun(
        &self,
        def: &mason_definition::Definition,
        vr: &crate::suites::OverRun,
        wt: &Path,
        again: &[String],
    ) -> BTreeMap<String, CutRest> {
        let mut out = BTreeMap::new();
        let picks = self.picks.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let mut units: Option<Option<Vec<crate::resume::Unit>>> = None;
        for name in again {
            let (Some((picked, groups)), Some(path), Some(suite)) = (
                picks.get(name),
                vr.cut_logs.get(name),
                def.testing.suite(name),
            ) else {
                continue;
            };
            let Ok(log) = crate::jobs::read_lossy(path) else {
                continue;
            };
            let units = units.get_or_insert_with(|| crate::resume::units_at(wt));
            let Some(units) = units.as_ref() else {
                continue;
            };
            let Some(rest) = crate::cutrerun::rest_of_pick(units, &log, groups) else {
                continue;
            };
            let id = &self.project().id;
            let hang = crate::cutrerun::hang_tests(
                &log,
                &self.d.store.test_medians(id, name, None).unwrap_or_default(),
            );
            let medians = self.d.store.target_medians(id, name).ok();
            let Ok(s) = crate::suites::narrow_for_cut_rest(
                suite,
                picked,
                &rest.rest,
                &hang,
                medians.as_ref(),
            ) else {
                continue;
            };
            let mut note = format!("{name}: {}", rest.note());
            if !hang.is_empty() {
                note.push_str(&format!(
                    "; still running at the kill, far past its recorded time, run in a shard of its own: {}",
                    hang.join(", ")
                ));
            }
            out.insert(
                name.clone(),
                CutRest {
                    suite: s,
                    rest: rest.rest,
                    note,
                },
            );
        }
        out
    }

    /// Split off the suites the owner has already stopped for the whole batch (every member
    /// skipped them, a member is forced, or Land now): they run nothing, so they must not
    /// queue for a slot. Returns the rest and a note per stopped suite, as `run_over` writes.
    fn without_stopped(
        &self,
        def: &mason_definition::Definition,
        names: Vec<String>,
    ) -> (Vec<String>, Vec<String>) {
        let members = self.members(def);
        let mut rest = vec![];
        let mut notes = vec![];
        for name in names {
            match members.stop_running(&self.d, &name) {
                Some(why) => {
                    if members.land_now(&self.d).is_some() {
                        members.note_stopped(&format!("suite:{name}"));
                    }
                    notes.push(format!("{name}: {why}"));
                }
                None => rest.push(name),
            }
        }
        (rest, notes)
    }

    /// The batch's wait for a unit ended because the owner pressed Land now or Force (#2536):
    /// the suites it was for run nothing. Land now records them as stopped (owed after the
    /// merge); Force promotes without them.
    fn stopped_over(&self, names: &[String], mut notes: Vec<String>) -> crate::suites::OverRun {
        let land_now = self.land_now();
        for n in names {
            if land_now {
                self.stopped
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(format!("suite:{n}"));
            }
            notes.push(format!(
                "{n}: {}",
                if land_now {
                    "land now by the owner ended the wait for a unit: it runs after the merge"
                } else {
                    "force by the owner ended the wait for a unit"
                }
            ));
        }
        crate::suites::OverRun {
            green: true,
            notes,
            ..Default::default()
        }
    }

    /// Run only the failing tests of each suite (#682): what a rerun and a bisect need when
    /// the red run already named them. `build`: build each suite first (a bisect subset is a
    /// fresh tree); `serial`: one test at a time. Proves less than a whole run, so nothing
    /// lands on it alone.
    #[allow(clippy::too_many_arguments)]
    fn run_alone(
        &self,
        def: &mason_definition::Definition,
        failing: &std::collections::BTreeMap<String, Vec<String>>,
        wt: &Path,
        log_dir: &Path,
        prefix: &str,
        build: bool,
        serial: bool,
    ) -> crate::suites::OverRun {
        let names: Vec<String> = failing.keys().cloned().collect();
        let (names, stopped) = self.without_stopped(def, names);
        if names.is_empty() {
            return crate::suites::OverRun {
                green: true,
                notes: stopped,
                ..Default::default()
            };
        }
        let (_lease, cover) = match self.hold_suites(def, &names, true) {
            Ok(l) => l,
            Err(e) if e == crate::remote::OWNER_STOPPED => {
                return self.stopped_over(&names, stopped);
            }
            Err(e) => {
                self.fail_service(e.clone());
                return crate::suites::OverRun {
                    green: false,
                    failed: BTreeSet::new(),
                    notes: vec![e],
                    failing: Default::default(),
                    ..Default::default()
                };
            }
        };
        let n = self.runs.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let stop = std::sync::atomic::AtomicBool::new(false);
        std::thread::scope(|sc| {
            sc.spawn(|| self.mirror(&stop));
            let r = crate::suites::run_alone(
                &self.d,
                self.project(),
                def,
                failing,
                wt,
                log_dir,
                &format!("{prefix}-{n}"),
                self.sink(),
                build,
                serial,
                &cover,
            );
            stop.store(true, std::sync::atomic::Ordering::SeqCst);
            self.heed_network(&r);
            r
        })
    }

    /// Run `asked`, the reproduced reds no ledger entry explains, at the batch's base before
    /// any cause is searched for (#3568): those tests alone, on any free runner, and once more
    /// for what the first run could not judge. The integration worktree is put back on the
    /// batch's tree. `None` when the batch stopped under it: nothing is recorded then.
    #[allow(clippy::too_many_arguments)]
    fn base_first(
        &self,
        def: &mason_definition::Definition,
        asked: &landing_triage::Named,
        errors: &landing_triage::Errors,
        members: &[u64],
        wt: &Path,
        branch: &str,
        asm: &Assembled,
        log_dir: &Path,
        batch_id: u64,
        round: usize,
    ) -> Option<landing_base_first::Outcome> {
        let mut reading = landing_base_first::Reading::default();
        // A tree a check has changed is not moved: the base stays unread.
        let clean = git::rev_parse(wt, "HEAD").is_ok_and(|h| h == asm.head)
            && git::run(wt, &["status", "--porcelain"]).is_ok_and(|s| s.is_empty());
        if clean {
            let n: usize = asked.values().map(Vec::len).sum();
            self.say(&format!(
                "batch #{batch_id}: running the {n} unexplained red test(s) at the base"
            ));
            match git::run(wt, &["checkout", "--detach", "--force", &asm.base_tip]) {
                Ok(_) => {
                    for attempt in 1..=2 {
                        let left = reading.unread(asked);
                        if left.is_empty() || self.forced() {
                            break;
                        }
                        let r = self.run_alone(
                            def,
                            &left,
                            wt,
                            log_dir,
                            &format!("b{batch_id}-r{round}base{attempt}"),
                            true,
                            true,
                        );
                        reading.take(&left, &r.test_report);
                    }
                }
                Err(e) => tracing::warn!(batch = batch_id, %e, "could not check out the base"),
            }
            if let Err(e) = crate::fixagent::restore(wt, branch, &asm.head) {
                self.fail_service(e);
                return None;
            }
        }
        if self.forced() {
            return None;
        }
        let found = landing_base_first::settle(
            &self.d,
            &landing_base_first::Checked {
                project: self.pid,
                project_name: &self.project().id,
                base: &asm.base_tip,
                members,
            },
            asked,
            &reading,
            errors,
        );
        let excused: landing_triage::Named = found
            .excused
            .iter()
            .map(|(s, t)| (s.clone(), t.iter().map(|(t, _)| t.clone()).collect()))
            .collect();
        red_tests::based(&self.d.store, batch_id, &excused, "red");
        red_tests::based(&self.d.store, batch_id, &found.different, "red_different");
        red_tests::based(&self.d.store, batch_id, &found.green, "green");
        Some(found)
    }

    /// The batch's tasks, for what the owner does to them while it verifies.
    fn members(&self, def: &mason_definition::Definition) -> crate::suites::Members {
        let mut m =
            crate::suites::Members::new(&self.member_tasks, def).in_project(&self.project().id);
        m.stopped = self.stopped.clone();
        let stack = self.stack();
        let link = self.link.clone();
        let d = self.d.clone();
        let dropped = self.dropped.clone();
        let waits: Vec<(TaskId, StepRunId)> = self
            .waits
            .iter()
            .filter(|w| self.member_tasks.contains(&w.task))
            .map(|w| (w.task, w.run))
            .collect();
        let hunt = self.hunt.clone();
        let cap = self.cfg.cause_cap;
        m.superseded = Some(Arc::new(move || {
            link.abandoned()
                .map(|why| format!("abandoned by the owner: {why}"))
                .or_else(|| hunt.over(&d, cap).then(|| cap_why(cap)))
                .or_else(|| stack.as_ref().and_then(|s| s.lost()))
                .or_else(|| {
                    let live: Vec<(TaskId, StepRunId)> = {
                        let dr = dropped.lock().unwrap_or_else(|e| e.into_inner());
                        waits
                            .iter()
                            .filter(|(t, _)| !dr.contains(&t.0))
                            .copied()
                            .collect()
                    };
                    run_departed(&d, &live).then(|| {
                        "a member left the batch (canceled or retried): its runs stop and the rest verify again".to_string()
                    })
                })
        }) as crate::hostedcheck::StopFn);
        m
    }

    /// Has the owner pressed Land now on a member of this running batch (and no freeze
    /// holds it back)?
    fn land_now(&self) -> bool {
        crate::suites::Members {
            tasks: self.member_tasks.clone(),
            project: self.project().id.clone(),
            ..Default::default()
        }
        .land_now(&self.d)
        .is_some()
    }

    /// The members landed: what Land now stopped is now owed by each, to be run on the base.
    fn defer_stopped(&self, landed: &[u64]) {
        let scopes: Vec<String> = self
            .stopped
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .cloned()
            .collect();
        if !scopes.is_empty() {
            crate::suites::defer_stopped(&self.d, &self.project().id, landed, &scopes);
        }
        let owed = self.own_owed.lock().unwrap_or_else(|e| e.into_inner()).clone();
        for (task, suite, what) in owed.iter().filter(|o| landed.contains(&o.0)) {
            crate::suites::owe_to_full_test(
                &self.d,
                &self.project().id,
                &[*task],
                &[format!("suite:{suite}")],
                false,
                &format!("landing did not run {what}; owed after the merge"),
            );
        }
    }

    /// The members that are forced at the head they joined with. Read live, as the owner may
    /// press Force while the batch is already verifying.
    fn forced_members(&self) -> Vec<TaskId> {
        self.waits
            .iter()
            .filter(|w| self.member_tasks.contains(&w.task) && forced_at(&self.d, w.task, &w.head))
            .map(|w| w.task)
            .collect()
    }

    /// What a verification gives when a member was forced under it: nothing counts, and the
    /// batch yields at the next boundary so its members queue again.
    fn forced_out(&self) -> crate::suites::OverRun {
        self.yielded
            .store(true, std::sync::atomic::Ordering::SeqCst);
        crate::suites::OverRun {
            green: false,
            failed: BTreeSet::new(),
            notes: vec![format!(
                "a member was forced by the owner: this batch stops and queues its tasks again; the forced one lands alone, the rest are verified in a new batch (tasks {:?})",
                self.forced_members()
                    .iter()
                    .chain(self.land_now_split().iter())
                    .map(|t| t.0)
                    .collect::<Vec<_>>()
            )],
            failing: Default::default(),
            ..Default::default()
        }
    }

    /// Has the cause hunt of this batch had its time (`on_red.cause_cap`)?
    fn cap_hit(&self) -> bool {
        self.hunt.over(&self.d, self.cfg.cause_cap)
    }

    /// Is a member forced while this batch is not a `force` one? Force does not spread: the
    /// batch stops where it is and queues its members again, and the forced one then lands
    /// alone in a batch of its own (#2391).
    fn forced(&self) -> bool {
        self.departed() || self.forced_other()
    }

    /// As [`Runner::forced`], without a member's departure.
    fn forced_other(&self) -> bool {
        // An abandoned batch stops the same way, whatever its kind, and so does one whose
        // cause hunt is out of time: nothing it runs from here counts.
        self.link.abandoned().is_some()
            || self.cap_hit()
            || (self.kind != "force"
                && (!self.forced_members().is_empty() || !self.land_now_split().is_empty()))
    }

    /// The members Land now takes out of this batch: marked while another member is not. The
    /// batch stops at the next boundary and queues its tasks again; each marked one lands in
    /// a batch of its own, and the rest are verified as a smaller batch.
    fn land_now_split(&self) -> Vec<TaskId> {
        if self.kind == "force" {
            return vec![];
        }
        crate::suites::Members {
            tasks: self.member_tasks.clone(),
            project: self.project().id.clone(),
            ..Default::default()
        }
        .land_now_split(&self.d)
    }

    fn verify(
        &self,
        def: &mason_definition::Definition,
        suites: &[String],
        wt: &Path,
        base: &str,
        log_dir: &Path,
        prefix: &str,
    ) -> crate::suites::OverRun {
        let green = || crate::suites::OverRun {
            green: true,
            failed: BTreeSet::new(),
            notes: vec![],
            failing: Default::default(),
            ..Default::default()
        };
        self.ev.ci_red_jobs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        self.ev.ci_red_pages
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        *self.ev.ci_infra.lock().unwrap_or_else(|e| e.into_inner()) = None;
        self.own_red.lock().unwrap_or_else(|e| e.into_inner()).clear();
        self.own_owed.lock().unwrap_or_else(|e| e.into_inner()).clear();
        // Force lands past verification, CI included.
        if self.kind == "force" {
            return green();
        }
        if self.forced() {
            return self.forced_out();
        }
        // Nothing run on a superseded stack counts: do not wait for slots to run it.
        if self.superseded().is_some() {
            return green();
        }
        // The commit this verification judges: what CI and the pull request are given, whatever
        // a suite does to the worktree afterwards (#2375).
        let head0 = git::rev_parse(wt, "HEAD").ok();
        // The lint tier runs first (s691): it takes seconds and names the files, where a red
        // found after the batch suite cost 15-25 min and then a bisect of the whole suite.
        // A half of a split of a CI red is judged by the CI jobs that were red, and nothing else:
        // the lint and the local suites were green over the whole batch, and the next round
        // verifies what remains in full before anything lands.
        let focused = self.cfg.mode.uses_candidate_ref()
            && self
                .ci_focus
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_some();
        let l = if focused {
            green()
        } else {
            self.lint_checks(def, wt, log_dir, prefix)
        };
        if !l.green {
            return crate::suites::OverRun {
                green: false,
                failed: l.failed,
                notes: l.notes,
                failing: Default::default(),
                ..Default::default()
            };
        }
        if self.kind == "solo" {
            // `verify = "after"`: the task's own test step ran on this base. Lint passed; what
            // lands must build; the other tiers run on the new tip once it is pushed.
            let f = self.build_floor(def, wt, base, log_dir, prefix);
            if !f.green {
                self.ev.floor_red
                    .store(true, std::sync::atomic::Ordering::SeqCst);
            }
            let mut out = f;
            out.notes.splice(0..0, l.notes);
            // The task's own tests ran in its test step on this base; the regression set is
            // the rest of the minimum (decision 3472).
            if out.green && !self.all_level_none(wt, base) {
                self.run_regression(&mut out, def, wt, base, log_dir, prefix);
            }
            return out;
        }
        // The lint tier's suites just ran, judged by their exit status. Run again through the
        // suites' own judge, `lint` (whose pass pattern a clean run never matches) read as
        // "proved nothing": red on a base that was green (batch #1601, 2026-12-15).
        let rest: Vec<String> = {
            let tier = self.cfg.tier("lint").map(|t| t.suites.clone());
            suites
                .iter()
                .filter(|s| !tier.as_ref().is_some_and(|t| t.contains(s)))
                .cloned()
                .collect()
        };
        let mut r = if focused {
            green()
        } else {
            self.run_batch_suites(def, rest, wt, base, log_dir, prefix)
        };
        // Land now stopped the tests (kept: the freeze, the merge and the build floor); what it
        // stopped is owed after the merge. What lands must still build.
        let land_now = self.land_now();
        // Forced while it ran: the suites were stopped, and nothing else is run.
        if self.forced() {
            let mut out = self.forced_out();
            out.notes.splice(0..0, r.notes);
            return out;
        }
        // A red does not end a verification whose members' tests were not run: the floor and
        // the minimum still run, so that no rerun or excuse of the red lands without them.
        let ci_mode = self.cfg.mode.uses_candidate_ref() || self.cfg.mode.uses_pr();
        let minimum_owed = !ci_mode && (land_now || !self.tests_taken(def, false).is_empty());
        if !r.green && !minimum_owed {
            return r;
        }
        r.notes.extend(l.notes);
        let outside = if self.cfg.mode.uses_candidate_ref() {
            head0
                .as_deref()
                .ok_or_else(|| "the worktree has no HEAD".to_string())
                .and_then(|h| self.ci_verify(wt, h))
        } else if self.cfg.mode.uses_pr() {
            head0
                .as_deref()
                .ok_or_else(|| "the worktree has no HEAD".to_string())
                .and_then(|h| self.pr_verify(wt, h))
        } else {
            // No suites for the batch, or some members' tests not run, and no CI: nothing has
            // built what is about to land, and the minimum is not proven.
            if self.cfg.batch_suites().is_none()
                || land_now
                || !self.tests_taken(def, false).is_empty()
            {
                let f = self.build_floor(def, wt, base, log_dir, prefix);
                if !f.green {
                    self.ev.floor_red
                        .store(true, std::sync::atomic::Ordering::SeqCst);
                }
                r.green &= f.green;
                r.failed.extend(f.failed);
                r.notes.extend(f.notes);
                if f.green && land_now {
                    // Land now stopped the testing, the fast tier included: owed after the
                    // merge, as any stopped suite is. The minimum still runs.
                    self.owe_stopped_fast_tier(&mut r, def, wt, base);
                } else if f.green && self.fast_tier.load(std::sync::atomic::Ordering::SeqCst) {
                    let t = self.fast_tests(def, wt, base, log_dir, prefix);
                    r.green &= t.green;
                    r.failed.extend(t.failed);
                    r.notes.extend(t.notes);
                }
                if f.green {
                    self.minimum(&mut r, def, wt, base, log_dir, prefix, land_now);
                }
            }
            return r;
        };
        match outside {
            Ok((true, notes, _)) => {
                r.notes.extend(notes);
                // CI was not waited for: nothing but the build floor has built the union.
                let ci_skipped = self
                    .stopped
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .iter()
                    .any(|s| s.starts_with("ci:"));
                if ci_skipped && self.cfg.mode.uses_candidate_ref() {
                    let f = self.build_floor(def, wt, base, log_dir, prefix);
                    if !f.green {
                        self.ev.floor_red
                            .store(true, std::sync::atomic::Ordering::SeqCst);
                    }
                    r.green = f.green;
                    r.failed.extend(f.failed);
                    r.notes.extend(f.notes);
                    if r.green && land_now {
                        // As above: Land now stopped the tests; the minimum still runs.
                        self.owe_stopped_fast_tier(&mut r, def, wt, base);
                    }
                    if r.green {
                        self.minimum(&mut r, def, wt, base, log_dir, prefix, land_now);
                    }
                }
            }
            Ok((false, notes, failed)) => {
                r.green = false;
                *self.ev.ci_red_jobs.lock().unwrap_or_else(|e| e.into_inner()) = failed.clone();
                r.failed.extend(failed);
                r.notes.extend(notes);
            }
            Err(e) => {
                // The service could not say: not the task's fault, and not red.
                // The batch cannot go on; it ends with this reason.
                self.ev.service_error
                    .lock()
                    .unwrap_or_else(|x| x.into_inner())
                    .get_or_insert(e.clone());
                r.green = false;
                r.notes.push(e);
            }
        }
        r
    }

    /// Land now is in effect: the fast tier is not run. Each suite
    /// it would have run counts as stopped (`suite:NAME`), so `defer_stopped` makes it a debt
    /// of every landed member, run on the base after the merge (s943). Says so in the notes.
    fn owe_stopped_fast_tier(
        &self,
        r: &mut crate::suites::OverRun,
        def: &mason_definition::Definition,
        wt: &Path,
        base: &str,
    ) {
        let Some(step) = def
            .steps
            .iter()
            .find(|s| s.kind == mason_definition::StepType::Test)
        else {
            return;
        };
        let members = self.members(def);
        let mut owed: BTreeSet<String> = BTreeSet::new();
        // The fast tier: each selected suite that declares a fast command.
        if self.fast_tier.load(std::sync::atomic::Ordering::SeqCst) {
            if let Ok(paths) = definition_selection::diff_paths(wt, &[base, "HEAD"]) {
                if !paths.is_empty() {
                    let impact = self.worktree_impact(wt, base, Some(paths));
                    let view = impact.view(def);
                    let def = view.as_ref().unwrap_or(def);
                    let names = impact.names(
                        &def.testing.impact,
                        with_replacements(step.suites.clone(), &impact),
                    );
                    owed.extend(names.into_iter().filter(|n| {
                        def.testing
                            .suite(n)
                            .is_some_and(|s| s.fast_command.is_some())
                    }));
                }
            }
        }
        for n in owed {
            members.note_stopped(&format!("suite:{n}"));
            r.notes.push(format!(
                "{n}: the fast tier was not run: land now by the owner; owed after the merge"
            ));
        }
    }

    /// The fast unit tier (s509): a batch whose every task had its testing skipped is built by the
    /// floor, which compiles test code and runs none of it. Each selected suite that declares a
    /// `fast_command` runs it here, so a merge that breaks a quick test (two green tasks each adding
    /// the same line to a list) is caught. The full run stays owed, as the skip debts say. A red
    /// puts the failing tests' names in `failed` (the suite's name when none can be read).
    fn fast_tests(
        &self,
        def: &mason_definition::Definition,
        wt: &Path,
        base: &str,
        log_dir: &Path,
        prefix: &str,
    ) -> crate::suites::OverRun {
        let d = &self.d;
        self.step(StepId::Fast);
        let mut out = crate::suites::OverRun {
            green: true,
            failed: BTreeSet::new(),
            notes: vec![],
            failing: Default::default(),
            ..Default::default()
        };
        let paths: Vec<String> = match definition_selection::diff_paths(wt, &[base, "HEAD"]) {
            Ok(paths) => paths,
            Err(e) => {
                let why = format!("the fast tier could not read the batch's diff: {e}");
                self.fail_service(why.clone());
                out.green = false;
                out.notes.push(why);
                return out;
            }
        };
        let Some(step) = def
            .steps
            .iter()
            .find(|s| s.kind == mason_definition::StepType::Test)
        else {
            return out;
        };
        if paths.is_empty() {
            return out;
        }
        let impact = self.worktree_impact(wt, base, Some(paths));
        let view = impact.view(def);
        let def = view.as_ref().unwrap_or(def);
        let names = impact.names(
            &def.testing.impact,
            with_replacements(step.suites.clone(), &impact),
        );
        let members = self.members(def);
        let fast_n = names
            .iter()
            .filter(|n| {
                def.testing
                    .suite(n)
                    .is_some_and(|s| s.fast_command.is_some())
            })
            .count();
        let mut fast_k = 0;
        for name in &names {
            let Some(suite) = def.testing.suite(name) else {
                continue;
            };
            // `{project_test}` in the fast command becomes the project's test command, as in `command`.
            let project_test = self.legacy_cmd(def).map(|c| c.test);
            let suite = match crate::suites::with_project_test(suite, project_test.as_deref()) {
                Ok(s) => s,
                Err(e) => {
                    out.notes.push(format!("{name}: fast tier not run: {e}"));
                    continue;
                }
            };
            let suite = &suite;
            let Some(cmd) = suite.fast_command.clone() else {
                continue;
            };
            fast_k += 1;
            self.suite_k_of_n(StepId::Fast, fast_k, fast_n, name);
            let spec = crate::hostedcheck::CheckSpec {
                id_prefix: format!("{prefix}-fast-{name}"),
                log_dir: log_dir.to_path_buf(),
                cmd,
                build: None,
                cwd: wt.to_path_buf(),
                env: vec![],
                limit: self.project().test_timeout,
                tree: crate::hostedcheck::tree_key(wt),
                holds: Default::default(),
                label: name.clone(),
                stop: Some({
                    let (d, m) = (d.clone(), members.clone());
                    Arc::new(move || m.forced(&d))
                }),
                place: Some((None, Box::new(crate::hostedcheck::without_build(suite)))),
                global: false,
                reuse_delivered: false,
            };
            match self.landing_check(
                def,
                d,
                &spec,
                self.test_step_needs(def, suite.build.is_some()),
            ) {
                Ok(o) if o.stopped.is_some() => out.notes.push(format!(
                    "{name}: fast tier not run to the end: {}",
                    o.stopped.unwrap_or_default()
                )),
                Ok(o) if o.passed => out.notes.push(format!("{name}: fast tier passes")),
                Ok(o) => {
                    out.green = false;
                    let failing = fast_failures(suite, &o.output);
                    // The failing tests are what is red, so the ladder bisects for the task
                    // whose change breaks them instead of blaming everyone the suite covers.
                    if failing.is_empty() {
                        out.failed.insert(name.clone());
                    } else {
                        out.failed.extend(failing.iter().cloned());
                    }
                    out.notes.push(if failing.is_empty() {
                        format!(
                            "{name}: the fast tier failed{}\n{}",
                            if o.timed_out { " (timed out)" } else { "" },
                            crate::jobs::tail(&o.output, 15)
                        )
                    } else {
                        format!("{name}: the fast tier failed in {}", failing.join(", "))
                    });
                }
                Err(e) => {
                    let why = format!("{name}: the fast tier gave no result: {e}");
                    self.fail_service(why.clone());
                    out.green = false;
                    out.notes.push(why);
                    return out;
                }
            }
        }
        out
    }

    /// The testing levels of the members over the batch's changed files: the tasks at `none`
    /// keep lint and build only.
    fn level_none_members(&self, wt: &Path, base: &str) -> BTreeSet<u64> {
        let paths = definition_selection::paths_between(wt, base, "HEAD").unwrap_or_default();
        let wants = crate::scope::wants_for(wt, &paths);
        let members: Vec<_> = self
            .member_tasks
            .iter()
            .map(|t| crate::suites::testing_of(&self.d, t.0))
            .collect();
        self.member_tasks
            .iter()
            .zip(crate::scope::member_levels(&members, &wants))
            .filter(|(_, l)| l.level == mason_core::testing_level::TestingLevel::None)
            .map(|(t, _)| t.0)
            .collect()
    }

    fn all_level_none(&self, wt: &Path, base: &str) -> bool {
        !self.member_tasks.is_empty()
            && self.level_none_members(wt, base).len() == self.member_tasks.len()
    }

    /// The members whose own test step the batch does not stand in for: their testing was
    /// skipped (a debt, immunity, a testing pause), or everyone under Land now.
    fn tests_taken(&self, def: &mason_definition::Definition, land_now: bool) -> Vec<TaskId> {
        let Some(step) = crate::suites::test_step_name(def) else {
            return vec![];
        };
        self.member_tasks
            .iter()
            .filter(|t| land_now || crate::suites::skip_for(&self.d, **t, "", &step).is_some())
            .copied()
            .collect()
    }

    /// The batch's suites, the regression set first and on its own: its waits are the
    /// minimum's, so a Land now meanwhile neither drops it nor runs it twice. The other suites
    /// run even when it is red: a rerun reruns only the red ones, and counts the rest as run.
    fn run_batch_suites(
        &self,
        def: &mason_definition::Definition,
        mut suites: Vec<String>,
        wt: &Path,
        base: &str,
        log_dir: &Path,
        prefix: &str,
    ) -> crate::suites::OverRun {
        let name = crate::suites::REGRESSION_SUITE;
        if !suites.iter().any(|s| s == name) || def.testing.suite(name).is_none() {
            return self.run_local(def, &suites, wt, base, log_dir, prefix);
        }
        suites.retain(|s| s != name);
        let first = {
            let _kept = KeptGuard::new(&self.kept, crate::remote::Kept::UntilBypass);
            self.run_local(
                def,
                &[name.to_string()],
                wt,
                base,
                log_dir,
                &format!("{prefix}-min"),
            )
        };
        if self.forced() {
            return first;
        }
        let mut r = self.run_local(def, &suites, wt, base, log_dir, prefix);
        r.green &= first.green;
        r.failed.extend(first.failed);
        r.failing.extend(first.failing);
        r.unfinished.extend(first.unfinished);
        r.timed_out.extend(first.timed_out);
        r.cut_logs.extend(first.cut_logs);
        r.passed.extend(first.passed);
        r.network = r.network.take().or(first.network);
        r.test_report.reds.extend(first.test_report.reds);
        r.test_report.passes.extend(first.test_report.passes);
        r.notes.splice(0..0, first.notes);
        r
    }

    /// Run the regression suite if this verification has not (decision 3472): what was green
    /// over this tree already is reused.
    fn run_regression(
        &self,
        r: &mut crate::suites::OverRun,
        def: &mason_definition::Definition,
        wt: &Path,
        base: &str,
        log_dir: &Path,
        prefix: &str,
    ) {
        let name = crate::suites::REGRESSION_SUITE.to_string();
        if def.testing.suite(&name).is_none()
            || r.passed.contains_key(&name)
            || r.failed.contains(&name)
        {
            return;
        }
        let _kept = KeptGuard::new(&self.kept, crate::remote::Kept::UntilBypass);
        let g = self.run_local(
            def,
            std::slice::from_ref(&name),
            wt,
            base,
            log_dir,
            &format!("{prefix}-min"),
        );
        // Run after all: a Land now that ended an earlier wait owes nothing for it.
        if g.passed.contains_key(&name) {
            self.stopped
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&format!("suite:{name}"));
        }
        r.passed.extend(g.passed);
        r.green &= g.green;
        r.failed.extend(g.failed);
        r.failing.extend(g.failing);
        r.notes.extend(g.notes);
    }

    /// The minimum every batch runs after lint and the build floor (decision 3472): the
    /// regression set, and the tests and exit scripts each member added or edited.
    #[allow(clippy::too_many_arguments)]
    fn minimum(
        &self,
        r: &mut crate::suites::OverRun,
        def: &mason_definition::Definition,
        wt: &Path,
        base: &str,
        log_dir: &Path,
        prefix: &str,
        land_now: bool,
    ) {
        let none = self.level_none_members(wt, base);
        let mut tasks = self.tests_taken(def, land_now);
        tasks.retain(|t| !none.contains(&t.0));
        let bypass = self.members(def).minimum_bypassed(&self.d);
        if bypass {
            r.notes.push(
                "the owner passed the minimum: own tests and the regression set were not run"
                    .to_string(),
            );
        } else if !self.all_level_none(wt, base) {
            self.run_regression(r, def, wt, base, log_dir, prefix);
        }
        if !tasks.is_empty() {
            self.own_tests(r, def, wt, base, log_dir, prefix, &tasks, bypass);
        }
    }

    /// The tests each of `tasks` added or edited, read from its diff, run by name and exit
    /// script by exit script, quickest first within [`OWN_TESTS_BUDGET_MS`]. What does not fit
    /// (or runs out of time, or the owner passed) is owed. A red is recorded against its task.
    #[allow(clippy::too_many_arguments)]
    fn own_tests(
        &self,
        r: &mut crate::suites::OverRun,
        def: &mason_definition::Definition,
        wt: &Path,
        base: &str,
        log_dir: &Path,
        prefix: &str,
        tasks: &[TaskId],
        bypass: bool,
    ) {
        let d = &self.d;
        let Some(step) = def
            .steps
            .iter()
            .find(|s| s.kind == mason_definition::StepType::Test)
        else {
            return;
        };
        let project_test = self.legacy_cmd(def).map(|c| c.test);
        // The suite that can run tests by name, and its command.
        let by_name = step.suites.iter().find_map(|n| {
            let s = crate::suites::with_project_test(def.testing.suite(n)?, project_test.as_deref())
                .ok()?;
            let t = s.rerun.filter(|t| t.contains("{tests}"))?;
            Some((n.clone(), t))
        });
        let exit_suite = step
            .suites
            .iter()
            .find(|n| n.starts_with("exit-scripts"))
            .cloned()
            .unwrap_or_else(|| "exit-scripts".into());
        let times = by_name
            .as_ref()
            .and_then(|(n, _)| d.store.test_medians(&self.project().id, n, None).ok())
            .unwrap_or_default();
        let weights = crate::exitcov_job::weights(&|p| std::fs::read_to_string(wt.join(p)).ok());
        let mut items = vec![];
        let _kept = KeptGuard::new(&self.kept, crate::remote::Kept::UntilBypass);
        // What the merged tree holds: a task parked in an earlier round is still a member, and
        // its tests are not in this tree.
        let merged = match crate::newtests::changed_in_range(wt, base, "HEAD") {
            Ok(a) => a,
            Err(e) => {
                let why = format!("the minimum could not read the batch's diff: {e}");
                self.fail_service(why.clone());
                r.green = false;
                r.notes.push(why);
                return;
            }
        };
        for t in tasks {
            let Some(w) = self.waits.iter().find(|w| w.task == *t) else {
                continue;
            };
            // The task's own diff, not the batch's: two tasks editing one file each answer for
            // the tests they changed.
            let read = git::run(wt, &["merge-base", base, &w.head])
                .and_then(|mb| crate::newtests::changed_in_range(wt, mb.trim(), &w.head));
            let mut own = match read {
                Ok(a) => a,
                Err(e) => {
                    let why = format!("the minimum could not read task #{}'s diff: {e}", t.0);
                    self.fail_service(why.clone());
                    r.green = false;
                    r.notes.push(why);
                    return;
                }
            };
            own.tests.retain(|t| merged.tests.contains(t));
            own.exits.retain(|p| merged.exits.contains(p));
            if let Some((suite, _)) = &by_name {
                for name in own.names() {
                    // The filter runs every test of this name: they all count.
                    let tail = format!("::{name}");
                    let ms: u64 = times
                        .iter()
                        .filter(|(k, _)| **k == name || k.ends_with(&tail))
                        .map(|(_, v)| *v)
                        .sum();
                    let timed = times.keys().any(|k| *k == name || k.ends_with(&tail));
                    items.push(OwnItem {
                        task: t.0,
                        suite: suite.clone(),
                        name,
                        exit: false,
                        ms: if timed { ms } else { UNTIMED_TEST_MS },
                    });
                }
            } else if let (false, Some(suite)) = (own.names().is_empty(), step.suites.first()) {
                let names = own.names().join(", ");
                r.notes.push(format!(
                    "task #{}: no suite can run tests by name; owed after the merge: {names}",
                    t.0
                ));
                self.own_owed
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push((t.0, suite.clone(), names));
            }
            for path in own.exits {
                let stem = path
                    .rsplit('/')
                    .next()
                    .unwrap_or_default()
                    .trim_end_matches(".sh")
                    .to_string();
                items.push(OwnItem {
                    task: t.0,
                    suite: exit_suite.clone(),
                    ms: weights.get(&stem).copied().unwrap_or(60).saturating_mul(1000),
                    name: path,
                    exit: true,
                });
            }
        }
        let (run, mut wait) = if bypass {
            (vec![], items)
        } else {
            fit_own(items, OWN_TESTS_BUDGET_MS)
        };
        if !wait.is_empty() {
            let list: Vec<&str> = wait.iter().map(|i| i.name.as_str()).collect();
            r.notes.push(format!(
                "own tests not run ({}), owed after the merge: {}",
                if bypass {
                    "the owner passed the minimum"
                } else {
                    "over the 10 minute limit"
                },
                list.join(", ")
            ));
        }
        // One run per task and suite for tests, one per exit script: a red names its owner.
        let mut runs: BTreeMap<(u64, String, String), Vec<OwnItem>> = BTreeMap::new();
        for i in run {
            let script = if i.exit { i.name.clone() } else { String::new() };
            runs.entry((i.task, i.suite.clone(), script))
                .or_default()
                .push(i);
        }
        if !runs.is_empty() {
            self.step(StepId::Fast);
        }
        let members = self.members(def);
        let runs_n = runs.len();
        for (k, ((task, suite, script), its)) in runs.into_iter().enumerate() {
            self.suite_k_of_n(StepId::Fast, k + 1, runs_n, &suite);
            let names: Vec<String> = its.iter().map(|i| i.name.clone()).collect();
            let quote = |n: &str| format!("'{}'", n.replace('\'', "'\\''"));
            let cmd = if script.is_empty() {
                let Some((_, t)) = &by_name else {
                    continue;
                };
                let words: Vec<String> = names.iter().map(|n| quote(n)).collect();
                t.replace("--exact ", "")
                    .replace("{tests}", &words.join(" "))
            } else {
                format!("bash {}", quote(&script))
            };
            let tree = crate::hostedcheck::tree_key(wt);
            let done = (tree.clone(), cmd.clone());
            if self
                .own_green
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains(&done)
            {
                continue;
            }
            let spec = crate::hostedcheck::CheckSpec {
                id_prefix: format!("{prefix}-own-{task}-{k}"),
                log_dir: log_dir.to_path_buf(),
                cmd,
                build: None,
                cwd: wt.to_path_buf(),
                env: vec![],
                limit: self.project().test_timeout,
                tree,
                holds: Default::default(),
                label: suite.clone(),
                stop: Some({
                    let (d, m) = (d.clone(), members.clone());
                    Arc::new(move || m.forced(&d)) as crate::hostedcheck::StopFn
                }),
                place: None,
                global: true,
                reuse_delivered: false,
            };
            let what = names.join(", ");
            let owe = || {
                self.own_owed
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push((task, suite.clone(), what.clone()));
            };
            match self.landing_check(def, d, &spec, self.test_step_needs(def, false)) {
                Ok(o) if o.stopped.is_some() => {
                    r.notes.push(format!(
                        "{suite}: own tests of task #{task} were not run to the end, owed after the merge: {}",
                        o.stopped.unwrap_or_default()
                    ));
                    owe();
                }
                Ok(o) if o.passed => {
                    self.own_green
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .insert(done);
                    r.notes.push(format!(
                        "{suite}: own tests of task #{task} pass ({what})"
                    ));
                }
                // Out of time is not red, unless a test had already failed.
                Ok(o)
                    if o.timed_out
                        && (!script.is_empty()
                            || crate::rerun::failing_names(&o.full).is_empty()) =>
                {
                    r.notes.push(format!(
                        "{suite}: own tests of task #{task} ran out of time, owed after the merge: {what}"
                    ));
                    owe();
                }
                Ok(o) => {
                    let failing: Vec<String> = if script.is_empty() {
                        crate::rerun::failing_names(&o.full)
                    } else {
                        let stem = script.rsplit('/').next().unwrap_or_default();
                        vec![stem.trim_end_matches(".sh").to_string()]
                    };
                    let known = crate::knownred::known_for(&d.store, &suite);
                    if crate::knownred::all_known(&failing, &known) {
                        r.notes.push(format!(
                            "{suite}: own tests of task #{task} are red only in known-red tests: {}",
                            failing.join(", ")
                        ));
                        continue;
                    }
                    let only = Added {
                        tests: names
                            .iter()
                            .map(|n| (String::new(), n.clone()))
                            .collect(),
                        exits: vec![],
                    };
                    let mut bad = if script.is_empty() {
                        crate::newtests::failing_among(&only, &o.full)
                    } else {
                        vec![script.clone()]
                    };
                    if bad.is_empty() {
                        bad = names.clone();
                    }
                    let log = crate::jobs::tail(&o.output, 15);
                    r.green = false;
                    r.failed.insert(suite.clone());
                    r.notes.push(format!(
                        "{suite}: own test of task #{task} failed ({})\n{log}",
                        bad.join(", ")
                    ));
                    self.own_red
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .push(OwnRed {
                            task,
                            suite: suite.clone(),
                            names: bad,
                            log,
                        });
                }
                Err(e) => {
                    let why = format!("{suite}: the own tests gave no result: {e}");
                    self.fail_service(why.clone());
                    r.green = false;
                    r.notes.push(why);
                    return;
                }
            }
        }
        for i in wait.drain(..) {
            self.own_owed
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push((i.task, i.suite, i.name));
        }
    }

    /// Every file any member task's diff touches: the only paths a guard's `<path>: <message>`
    /// line may blame.
    fn union_files(&self) -> Vec<String> {
        let all: BTreeSet<&String> = self.fps.values().flat_map(|f| f.files.iter()).collect();
        all.into_iter().cloned().collect()
    }

    /// The files a lint-shaped red names. A red of the lint tier has them from `lint_checks`;
    /// a red whose only failing tests are the `ci_gates` fmt and SPDX checks has them from a
    /// lint run now (it takes seconds). `None` for any other red.
    fn lint_blame_files(
        &self,
        def: &mason_definition::Definition,
        vr: &crate::suites::OverRun,
        wt: &Path,
        log_dir: &Path,
        prefix: &str,
        floor_red: bool,
    ) -> Option<Vec<String>> {
        let tier_suites: Vec<String> = self
            .cfg
            .tier("lint")
            .map(|t| t.suites.clone())
            .unwrap_or_default();
        if vr.failed.is_empty() {
            return None;
        }
        if vr.failed.iter().all(|f| tier_suites.contains(f)) {
            let f = self.ev.lint_files
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            return Some(f);
        }
        if floor_red && !vr.failed.is_empty() {
            let f = self.ev.lint_files
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            return Some(f);
        }
        if vr.failed.iter().all(|f| is_gate_test(f)) {
            let l = self.lint_checks(def, wt, log_dir, prefix);
            if l.green {
                return None;
            }
            let f = self.ev.lint_files
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            return Some(f);
        }
        None
    }

    /// The lint tier (`[[tier]] name = "lint"` in `.mason/landing.toml`): the `command` of each
    /// suite it names runs in the batch's worktree on every batch, whether or not its tests
    /// were skipped; only the owner's force stops it. A red names the files and lines the
    /// output points at, so the parked batch says what to fix.
    fn lint_checks(
        &self,
        def: &mason_definition::Definition,
        wt: &Path,
        log_dir: &Path,
        prefix: &str,
    ) -> crate::suites::OverRun {
        let _kept = KeptGuard::new(&self.kept, crate::remote::Kept::Always);
        let d = &self.d;
        let mut out = crate::suites::OverRun {
            green: true,
            failed: BTreeSet::new(),
            notes: vec![],
            failing: Default::default(),
            ..Default::default()
        };
        let Some(tier) = self.cfg.tier("lint") else {
            return out;
        };
        self.step(StepId::Lint);
        *self.lint_clean_at.lock().unwrap_or_else(|e| e.into_inner()) = None;
        let mut clean = 0usize;
        let members = self.members(def);
        for (k, name) in tier.suites.iter().enumerate() {
            self.suite_k_of_n(StepId::Lint, k + 1, tier.suites.len(), name);
            let Some(suite) = def.testing.suite(name) else {
                out.green = false;
                out.failed.insert(name.clone());
                out.notes.push(format!(
                    "{name}: the lint tier names a suite the definition does not have"
                ));
                continue;
            };
            if let Some(why) = members.forced(d) {
                out.notes.push(format!("{name}: not run: {why}"));
                continue;
            }
            // #811: the lint tier runs on this Mac unless the tier says `where = "remote"` (or
            // its old spelling `"github"`); then the suite's own `remote`/`runs_on` and the
            // project's placement decide, as for any suite: GitHub or a paired node.
            let github = mason_landing::config::is_remote(tier.place.as_deref());
            // Decision 2967: leave out the cargo checks this batch has no Rust for, and those a
            // whole run already proved on this exact tree.
            let credit = if name == "lint" {
                let tree = git::run(wt, &["rev-parse", "HEAD^{tree}"])
                    .map(|s| s.trim().to_string())
                    .unwrap_or_default();
                if tree.is_empty() {
                    Default::default()
                } else {
                    crate::suites::lint_credit(
                        &d.store,
                        &self.project().id,
                        def,
                        &tree,
                        &self.union_files(),
                    )
                }
            } else {
                Default::default()
            };
            out.notes.extend(credit.notes.iter().map(|n| format!("{name}: {n}")));
            let spec = crate::hostedcheck::CheckSpec {
                id_prefix: format!("{prefix}-lint-{name}"),
                log_dir: log_dir.to_path_buf(),
                cmd: suite.command.clone(),
                build: None,
                cwd: wt.to_path_buf(),
                env: credit.env.clone(),
                limit: self.project().test_timeout,
                tree: crate::hostedcheck::tree_key(wt),
                holds: Default::default(),
                label: name.clone(),
                stop: Some({
                    let (d, m) = (d.clone(), members.clone());
                    Arc::new(move || m.forced(&d)) as crate::hostedcheck::StopFn
                }),
                place: match (github, self.member_tasks.first()) {
                    (true, Some(t)) => {
                        Some((Some(*t), Box::new(crate::hostedcheck::without_build(suite))))
                    }
                    _ => None,
                },
                global: false,
                reuse_delivered: false,
            };
            let remote = github && crate::hostedcheck::goes_remote(d, &spec);
            // Work that goes to GitHub holds runner units, not a local slot, while it waits (#818).
            let began = std::time::Instant::now();
            // Named as the agent's check result names it: "on node marmot", "on GitHub Actions".
            let ran_on = if remote {
                crate::hostedcheck::where_ran(d, &spec)
            } else {
                "on this Mac".to_string()
            };
            let took = |s: u64| {
                if s >= 60 {
                    format!("{}m{:02}s", s / 60, s % 60)
                } else {
                    format!("{s}s")
                }
            };
            let known = self.union_files();
            let result = match injected(&self.project().path, "lint") {
                Some(e) => Err(e),
                None => self.retry_check(&spec, || {
                    let o = self.run_held(
                        def,
                        d,
                        &spec,
                        crate::sched::needs_of(&crate::jobs::build_uses(), None),
                    )?;
                    if !o.passed && o.stopped.is_none() && env_lint_failure(&o.full, &known) {
                        // #2491: a registry or network error without a changed file supplies no lint verdict.
                        return Err(crate::remote::env_err(
                            &crate::jobs::tail(&o.output, 3).replace('\n', " | "),
                        ));
                    }
                    Ok(o)
                }),
            };
            match result {
                Ok(o) if o.stopped.is_some() => out.notes.push(format!(
                    "{name}: not run to the end: {}",
                    o.stopped.unwrap_or_default()
                )),
                Ok(o) if o.passed => {
                    clean += 1;
                    out.notes.push(format!(
                        "{name}: clean ({ran_on}, {})",
                        took(began.elapsed().as_secs())
                    ))
                }
                Ok(o) => {
                    out.green = false;
                    out.failed.insert(name.clone());
                    *self.ev.lint_files.lock().unwrap_or_else(|e| e.into_inner()) =
                        lint_files(&o.full, &known);
                    *self.ev.lint_where.lock().unwrap_or_else(|e| e.into_inner()) =
                        lint_places(&o.full);
                    *self.ev.lint_text.lock().unwrap_or_else(|e| e.into_inner()) = o.full.clone();
                    out.notes.push(format!(
                        "{name}: the batch is not lint clean ({ran_on}){}{}\n{}",
                        if o.timed_out { " (timed out)" } else { "" },
                        lint_places(&o.full),
                        crate::jobs::tail(&o.output, 15)
                    ));
                }
                Err(e) => {
                    let why = format!("{name}: the lint check gave no result: {e}");
                    self.fail_service(why.clone());
                    out.green = false;
                    out.notes.push(why);
                    return out;
                }
            }
        }
        *self.lint_clean_at.lock().unwrap_or_else(|e| e.into_inner()) = lint_clean_sha(
            out.green,
            clean,
            tier.suites.len(),
            git::rev_parse(wt, "HEAD").ok(),
        );
        out
    }

    /// Post `mason/lint` (and `mason/windows-check`) as `success` on the commit about to be
    /// pushed to the base, so the push's CI skips what this batch already ran (R9). Nothing is
    /// posted unless a tier this batch ran itself on exactly that commit was green; a failed
    /// post is logged and never stops the landing.
    fn post_landing_statuses(&self, head: &str, fast_forward: bool) {
        let Some(host) = &self.host else { return };
        let lint = self
            .lint_clean_at
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let windows = self
            .windows_clean_at
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let batch = self.batch_id.load(std::sync::atomic::Ordering::SeqCst);
        for context in lint_status_plan(head, fast_forward, lint.as_deref(), windows.as_deref()) {
            let why = format!("batch #{batch}: this commit passed the landing {context} tier");
            if let Err(e) = host.post_commit_status(head, context, "success", &why) {
                tracing::warn!(
                    batch,
                    "could not post the {context} status on {head}: {}",
                    e.detail
                );
            }
        }
    }

    /// The check after the base moved under a verified batch (P4): the lint tier and the build
    /// floor on the folded tree, and the fast tier when every task's testing was skipped. The
    /// suites are not run again; the caller owes them (`owe_moved`). A red is the batch's.
    fn moved_checks(
        &self,
        def: &mason_definition::Definition,
        wt: &Path,
        base: &str,
        log_dir: &Path,
        prefix: &str,
    ) -> crate::suites::OverRun {
        let red = |r: crate::suites::OverRun| crate::suites::OverRun {
            green: false,
            failed: r.failed,
            notes: r.notes,
            failing: Default::default(),
            ..Default::default()
        };
        let mut l = self.lint_checks(def, wt, log_dir, prefix);
        if !l.green {
            return red(l);
        }
        let f = self.build_floor(def, wt, base, log_dir, prefix);
        if !f.green {
            self.ev.floor_red
                .store(true, std::sync::atomic::Ordering::SeqCst);
            return red(f);
        }
        l.notes.extend(f.notes);
        if self.fast_tier.load(std::sync::atomic::Ordering::SeqCst) {
            let t = self.fast_tests(def, wt, base, log_dir, prefix);
            if !t.green {
                return red(t);
            }
            l.notes.extend(t.notes);
        }
        crate::suites::OverRun {
            green: true,
            notes: l.notes,
            ..Default::default()
        }
    }

    /// The suites a landing did not run again because the base moved under it are owed by each
    /// task that landed, to the scheduled full test when the project has one (P4, P7). Says so
    /// in the batch's note.
    fn owe_moved(&self, owed: &BTreeSet<String>, landed: &[u64], what: &str) {
        if owed.is_empty() || landed.is_empty() {
            return;
        }
        let names = owed.iter().cloned().collect::<Vec<_>>().join(", ");
        let scheduled = crate::schedule::has_full_test_trigger(&self.project().schedules());
        let to = if scheduled {
            "the scheduled full test"
        } else {
            "the run after the merge"
        };
        let why = format!(
            "{}{what} landed: lint and the build ran on the folded tree, {names} did not run again; owed to {to}",
            crate::suites::MOVED_BASE_DEBT
        );
        crate::suites::owe_to_full_test(
            &self.d,
            &self.project().id,
            landed,
            &owed
                .iter()
                .map(|n| format!("suite:{n}"))
                .collect::<Vec<_>>(),
            scheduled,
            &why,
        );
        self.sub_notes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(format!("{what}: {why}"));
    }

    /// The build floor. A batch that no suite verifies (the project has no batch tier) and no
    /// CI checks was, until 2026-11-13, promoted with nothing having built it: a task's own
    /// test run covers the task, never the union, and when the owner skips testing it covers
    /// nothing at all. Nine batches of that day stacked on a `landing.rs` that did not parse.
    ///
    /// The floor builds the union: the `build` of the test step's suites that the impact map
    /// selects for the batch's diff, once each, unless this exact tree already passed the
    /// suite. That compiles (and links) the tests without running them, which is what stops
    /// code that does not build, for a fraction of a test run, and in the integration
    /// worktree, whose build directory stays warm. A suite with no `build` has nothing to
    /// run here.
    fn build_floor(
        &self,
        def: &mason_definition::Definition,
        wt: &Path,
        base: &str,
        log_dir: &Path,
        prefix: &str,
    ) -> crate::suites::OverRun {
        let _kept = KeptGuard::new(&self.kept, crate::remote::Kept::Always);
        let green = || crate::suites::OverRun {
            green: true,
            failed: BTreeSet::new(),
            notes: vec![],
            failing: Default::default(),
            ..Default::default()
        };
        let paths: Vec<String> = match definition_selection::diff_paths(wt, &[base, "HEAD"]) {
            Ok(paths) => paths,
            Err(e) => {
                let why = format!("the build floor could not read the batch's diff: {e}");
                self.fail_service(why.clone());
                return crate::suites::OverRun {
                    green: false,
                    failed: BTreeSet::new(),
                    notes: vec![why],
                    failing: Default::default(),
                    ..Default::default()
                };
            }
        };
        let Some(step) = def
            .steps
            .iter()
            .find(|s| s.kind == mason_definition::StepType::Test)
        else {
            return green();
        };
        if paths.is_empty() {
            return green();
        }
        let impact = self.worktree_impact(wt, base, Some(paths));
        let view = impact.view(def);
        let def = view.as_ref().unwrap_or(def);
        let names = impact.names(
            &def.testing.impact,
            with_replacements(step.suites.clone(), &impact),
        );
        self.step(StepId::Build);
        self.build_suites(def, &names, wt, log_dir, prefix, "the batch", true)
    }

    /// Run the `build` of each named suite in `wt`, holding one `compile` slot for each. `what`
    /// is what is being built, for the notes. A build that fails (or times out) is red for its
    /// suite, with the end of its output; a build that cannot be run ends the batch, as any
    /// service that cannot answer does.
    #[allow(clippy::too_many_arguments)]
    fn build_suites(
        &self,
        def: &mason_definition::Definition,
        names: &[String],
        wt: &Path,
        log_dir: &Path,
        prefix: &str,
        what: &str,
        // The owner's skips and force stop the builds (the batch's floor, not the base's).
        stoppable: bool,
    ) -> crate::suites::OverRun {
        let d = &self.d;
        let members = if stoppable {
            self.members(def)
        } else {
            crate::suites::Members::default()
        };
        let mut out = crate::suites::OverRun {
            green: true,
            failed: BTreeSet::new(),
            notes: vec![],
            failing: Default::default(),
            ..Default::default()
        };
        let tree = git::run(wt, &["rev-parse", "HEAD^{tree}"])
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        let project_test = self.legacy_cmd(def).map(|c| c.test);
        let build_n = names
            .iter()
            .filter(|n| def.testing.suite(n).is_some_and(|s| s.build.is_some()))
            .count();
        let mut build_k = 0;
        for name in names {
            let Some(suite) = def.testing.suite(name) else {
                continue;
            };
            if suite.build.is_none() {
                continue;
            }
            build_k += 1;
            self.suite_k_of_n(StepId::Build, build_k, build_n, name);
            // Identical code never tests twice: a tree that passed the suite builds.
            if !tree.is_empty() && matches!(d.store.evidence(&tree, name), Ok(Some(_))) {
                out.notes.push(format!(
                    "{name}: this exact tree already passed, not built again"
                ));
                continue;
            }
            // A whole run of the suite on this tree (the test step's, a check's, post-land's)
            // built it (#3124).
            if let Some(run) =
                crate::suites::built_on_tree(&d.store, &self.project().id, def, suite, &tree)
            {
                out.notes.push(format!(
                    "{name}: this exact tree was built by a whole run ({run}), not built again"
                ));
                continue;
            }
            let build = match crate::suites::with_project_test(suite, project_test.as_deref()) {
                Ok(s) => s.build,
                // A definition that cannot say what to build is not a red of the tree: the batch
                // ends with the reason, nobody is blamed, and nothing lands.
                Err(e) => {
                    let why = format!("{name}: cannot build {what}: {e}");
                    self.fail_service(why.clone());
                    out.green = false;
                    out.notes.push(why);
                    return out;
                }
            };
            let Some(build) = build else {
                continue;
            };
            if let Some(why) = members.stop(d, name) {
                out.notes.push(format!("{name}: {what} not built: {why}"));
                continue;
            }
            let floor_needs = crate::sched::needs_of(&crate::jobs::build_uses(), None);
            // #816: the floor builds on this Mac (warm target directory, no runner queue) unless
            // `floor_where = "remote"` (or `"github"`), or the suite names a runner of another OS
            // than this Mac's. Then the suite's own placement (#815) decides, as before: GitHub
            // or a paired node.
            let here = !crate::place::coordinator_only(d)
                && !self.cfg.floor_remote()
                && suite
                    .runs_on
                    .as_deref()
                    .is_none_or(|r| r.starts_with("macos"));
            let mk = |id_prefix: String, github: bool| crate::hostedcheck::CheckSpec {
                id_prefix,
                log_dir: log_dir.to_path_buf(),
                cmd: build.clone(),
                build: None,
                cwd: wt.to_path_buf(),
                env: vec![],
                limit: self.project().test_timeout,
                tree: crate::hostedcheck::tree_key(wt),
                holds: Default::default(),
                label: name.clone(),
                stop: stoppable.then(|| {
                    let (d, m, name) = (d.clone(), members.clone(), name.clone());
                    Arc::new(move || m.stop(&d, &name)) as crate::hostedcheck::StopFn
                }),
                // #815: the suite's own placement (its `runs_on`, `remote = false`, device rules)
                // decides; no task owns a batch.
                place: github.then(|| (None, Box::new(crate::hostedcheck::without_build(suite)))),
                global: false,
                reuse_delivered: false,
            };
            let spec = mk(format!("{prefix}-floor-{name}"), !here);
            let ran_on = if !here && crate::hostedcheck::goes_remote(d, &spec) {
                crate::hostedcheck::where_ran(d, &spec)
            } else {
                "on this Mac".to_string()
            };
            let began = std::time::Instant::now();
            let took = || {
                let s = began.elapsed().as_secs();
                if s >= 60 {
                    format!("{}m{:02}s", s / 60, s % 60)
                } else {
                    format!("{s}s")
                }
            };
            let mut ran_on = ran_on;
            let result = self.retry_check(&spec, || {
                let result = self.run_held(def, d, &spec, floor_needs.clone());
                // #962: preserve the build floor's fallback for a GitHub outage when this Mac
                // can run builds. A pickup wait still follows the check's placement rules.
                if !here
                    && !crate::place::coordinator_only(d)
                    && result
                        .as_ref()
                        .is_err_and(|e| crate::hostedcheck::is_outage(e))
                {
                    out.notes.push(format!(
                        "{name}: no GitHub runner took the build of {what}; building it on this Mac"
                    ));
                    ran_on = "on this Mac".to_string();
                    let local = mk(format!("{prefix}-floor-{name}-here"), false);
                    return self.run_held(def, d, &local, floor_needs.clone());
                }
                result
            });
            match result {
                Ok(o) if o.stopped.is_some() => out.notes.push(format!(
                    "{name}: {what} not built to the end: {}",
                    o.stopped.unwrap_or_default()
                )),
                Ok(o) if o.passed => out
                    .notes
                    .push(format!("{name}: {what} builds ({ran_on}, {})", took())),
                Ok(o) => {
                    out.green = false;
                    out.failed.insert(name.clone());
                    // A build error names `--> file:line` too: the floor blames by file.
                    *self.ev.lint_files.lock().unwrap_or_else(|e| e.into_inner()) =
                        lint_files(&o.full, &self.union_files());
                    *self.ev.lint_text.lock().unwrap_or_else(|e| e.into_inner()) = o.full.clone();
                    out.notes.push(format!(
                        "{name}: {what} does not build ({ran_on}, {}){}{}\n{}",
                        took(),
                        if o.timed_out {
                            " (the build timed out)"
                        } else {
                            ""
                        },
                        lint_places(&o.full),
                        crate::jobs::tail(&o.output, 15)
                    ));
                }
                Err(e) => {
                    let why = format!("{name}: the build of {what} gave no result: {e}");
                    self.fail_service(why.clone());
                    out.green = false;
                    out.notes.push(why);
                    return out;
                }
            }
        }
        out
    }

    /// Does the base itself build the suites that failed? `Some(why)` says it does not. The
    /// look is taken in the integration worktree, whose build directory is warm, and the
    /// batch's tree is put back as it was before this returns.
    #[allow(clippy::too_many_arguments)]
    fn base_builds(
        &self,
        def: &mason_definition::Definition,
        names: &[String],
        wt: &Path,
        base: &str,
        head: &str,
        log_dir: &Path,
        prefix: &str,
    ) -> Result<Option<String>, String> {
        let branch = self.project().base.clone();
        let lock = self.d.repo_lock(self.pid);
        {
            let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
            git::run(wt, &["checkout", "--force", "--detach", base]).map_err(|e| {
                format!("could not check out {branch} to see whether it builds: {e}")
            })?;
        }
        // A build that gives no result is the environment's, not the base's verdict: look again
        // a few times in place (decision 3162) before the batch is held for it.
        let mut attempt = 0u32;
        let (r, err) = loop {
            attempt += 1;
            let r = if let Some(t) = injected_once(&self.project().path, "base") {
                self.fail_service(t);
                crate::suites::OverRun::default()
            } else {
                self.build_suites(def, names, wt, log_dir, prefix, "the base", false)
            };
            match self.take_service_error() {
                Some(e) if environment_failure(&e) && attempt < 3 => {
                    std::thread::sleep(std::time::Duration::from_millis(500 * u64::from(attempt)));
                }
                err => break (r, err),
            }
        };
        {
            let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
            git::run(wt, &["checkout", "--force", "--detach", head]).map_err(|e| {
                format!("could not put the batch's tree back after building {branch}: {e}")
            })?;
        }
        if let Some(e) = err {
            return Err(e);
        }
        if r.green {
            return Ok(None);
        }
        let first = r
            .notes
            .iter()
            .find(|n| n.contains("does not build"))
            .and_then(|n| n.lines().next())
            .unwrap_or("it does not build");
        // The first line only says which suite; the compiler's own first error says why, and
        // without it nine identical failures cannot be told from one cause.
        let cause = r
            .notes
            .iter()
            .filter(|n| n.contains("does not build"))
            .flat_map(|n| n.lines().skip(1))
            .find(|l| l.contains("error"))
            .map(|l| format!(": {}", l.trim()))
            .unwrap_or_default();
        Ok(Some(format!(
            "{branch} does not build ({first}{cause}), so the red is not this batch's: nobody is blamed and nothing lands until it does"
        )))
    }

    fn landing_check(
        &self,
        def: &mason_definition::Definition,
        d: &Arc<Daemon>,
        spec: &crate::hostedcheck::CheckSpec,
        local: mason_scheduler::Needs,
    ) -> Result<crate::hostedcheck::CheckOutcome, String> {
        self.retry_check(spec, || self.run_held(def, d, spec, local.clone()))
    }

    /// Retry only the check that gave no verdict. After three reruns the same batch is held
    /// with its worktrees and results, and probes for recovery without holding a runner lease.
    fn retry_check(
        &self,
        spec: &crate::hostedcheck::CheckSpec,
        mut run: impl FnMut() -> Result<crate::hostedcheck::CheckOutcome, String>,
    ) -> Result<crate::hostedcheck::CheckOutcome, String> {
        const ENV_RERUNS: u32 = 3;
        let d = &self.d;
        let mut misses: u32 = 0;
        let mut held = None;
        let mut retry_at = Instant::now();
        loop {
            if let Some(note) = spec.stop.as_ref().and_then(|f| f()) {
                return Ok(crate::hostedcheck::CheckOutcome {
                    passed: false,
                    timed_out: false,
                    output: String::new(),
                    full: String::new(),
                    id: String::new(),
                    stopped: Some(note),
                    phase: None,
                    reused: None,
                });
            }
            if misses > 0 {
                if d.is_shutting_down() || self.yield_now() {
                    self.yielded
                        .store(true, std::sync::atomic::Ordering::SeqCst);
                    return Err(
                        "the wait for the check ended for a daemon update or shutdown".into(),
                    );
                }
                if self.member_tasks.iter().all(|t| self.left(t.0)) {
                    self.yielded
                        .store(true, std::sync::atomic::Ordering::SeqCst);
                    return Err(
                        "every task of the batch left landing while the check waited".into(),
                    );
                }
            }
            let left = retry_at.saturating_duration_since(Instant::now());
            if !left.is_zero() {
                crate::bg::sleep(left.min(crate::node_exec::poll_interval()));
                continue;
            }
            match run() {
                Err(e)
                    if crate::remote::environmental(&e).is_some()
                        || crate::hostedcheck::is_outage(&e) =>
                {
                    let why = crate::remote::environmental(&e)
                        .or_else(|| e.strip_prefix(crate::hostedcheck::OUTAGE_PREFIX))
                        .unwrap_or(&e);
                    let label = if spec.label.is_empty() {
                        "check"
                    } else {
                        &spec.label
                    };
                    let message = if why.contains("pickup deadline")
                        || why.contains("no node or GitHub runner")
                    {
                        crate::hostedcheck::placement_wait_line(d, spec)
                    } else {
                        format!("{label}: waiting to rerun the check ({why})")
                    };
                    self.say(&message);
                    self.alive(d.cfg.env_retry.as_secs().max(1));
                    misses = misses.saturating_add(1);
                    if misses > ENV_RERUNS && held.is_none() {
                        held = Some(WaitingCheck::start(
                            self,
                            &format!("{message}; {why}; the batch's run results are kept"),
                        ));
                    }
                    retry_at = Instant::now()
                        + crate::remote::env_backoff(d.cfg.env_retry, (misses - 1).min(ENV_RERUNS));
                }
                r => return r,
            }
        }
    }

    /// Note why the batch cannot go on; it ends with this reason.
    fn fail_service(&self, e: String) {
        self.ev.service_error
            .lock()
            .unwrap_or_else(|x| x.into_inner())
            .get_or_insert(e);
    }

    /// What the definition's test step uses: the re-test of a landing holds it,
    /// without `compile` when a build ran first.
    fn test_step_needs(
        &self,
        def: &mason_definition::Definition,
        built: bool,
    ) -> mason_scheduler::Needs {
        def.steps
            .iter()
            .find(|s| s.kind == mason_definition::StepType::Test)
            .map_or_else(Default::default, |s| {
                if built {
                    crate::sched::needs_of(&crate::jobs::tests_uses(&s.uses), None)
                } else {
                    crate::sched::needs_of(&s.uses, None)
                }
            })
    }

    /// Take `needs` from the broker for a verification, ranked as the batch's first
    /// task. The wait is outside every timeout (those start after it). With `watch`,
    /// the wait ends if all the batch's tasks have left the landing step. Nothing
    /// to hold gives `Ok(None)`.
    fn hold(
        &self,
        def: &mason_definition::Definition,
        needs: mason_scheduler::Needs,
        watch: bool,
    ) -> Result<Option<crate::sched::Lease>, String> {
        self.hold_hopping(def, needs, watch, None)
    }

    /// [`Self::hold`] for a request for runner units that may move to a node's unit while it
    /// waits (`hop`, see [`crate::gha_hop`]): the next node poll that finds room for the suite
    /// re-opens it for that node, keeping its place in line. The lease then holds the node's
    /// unit and no runner unit, and the run it covers goes to that node.
    fn hold_hopping(
        &self,
        def: &mason_definition::Definition,
        needs: mason_scheduler::Needs,
        watch: bool,
        hop: Option<crate::sched::HopTarget>,
    ) -> Result<Option<crate::sched::Lease>, String> {
        if !needs.exclusive && needs.amounts.is_empty() {
            return Ok(None);
        }
        let d = &self.d;
        if needs.amounts.keys().any(|n| n.starts_with("device:")) {
            d.targets.declare_all(d);
        }
        for name in needs.amounts.keys() {
            if !name.starts_with("llm:")
                && !name.starts_with("device:")
                && crate::nodes::nid_of_resource(name).is_none()
            {
                d.broker
                    .declare(name, def.resources.get(name).copied().unwrap_or(1));
            }
        }
        let owner = match self.owner(def, watch) {
            Ok(Some(o)) => o,
            Ok(None) => return Ok(None),
            Err(e) => return Err(e),
        };
        let slot_deadline = *self
            .slot_deadline
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let alive = || {
            !d.is_shutting_down()
                && owner.alive(d)
                && slot_deadline.is_none_or(|t| Instant::now() < t)
        };
        let label = format!(
            "batch #{}",
            self.batch_id.load(std::sync::atomic::Ordering::SeqCst)
        );
        match hop {
            Some(hop) => d.broker.acquire_hopping(
                owner.task,
                &label,
                owner.rank,
                needs,
                &alive,
                &mut |_| {},
                false,
                None,
                hop,
            ),
            None => d
                .broker
                .acquire(owner.task, &label, owner.rank, needs, &alive, &mut |_| {}),
        }
        .map(Some)
        .map_err(|_| {
            if owner.owner_stop(d) {
                crate::remote::OWNER_STOPPED.into()
            } else {
                "every task of the batch left the landing step while it waited".into()
            }
        })
    }

    /// Hold what `spec` needs, ranked as the batch's first task, then run it: a check that goes
    /// to GitHub takes the runner units of its jobs and no slot of this machine, and is pushed
    /// once they are granted (#818); one that runs here takes `local`. A run that attaches to
    /// one already out takes the local slots as before and pushes nothing new. The wait is
    /// outside the command's timeout, and the hold ends with the run.
    fn run_held(
        &self,
        def: &mason_definition::Definition,
        d: &Arc<Daemon>,
        spec: &crate::hostedcheck::CheckSpec,
        local: mason_scheduler::Needs,
    ) -> Result<crate::hostedcheck::CheckOutcome, String> {
        // A check bound for GitHub holds runner units and one bound for a node holds that node's
        // unit; neither takes a slot here while it is out, so a heat hold on this Mac does not
        // stop it. A run already out is followed and takes nothing new.
        let units = crate::hostedcheck::pool_units(d, spec)
            .or_else(|| crate::hostedcheck::node_units(d, spec))
            .filter(|_| !crate::hostedcheck::pending(d, spec));
        let (lease, grant) = match units {
            Some(u) => {
                // Queued for GitHub runner units, a check of a suite (the build floor) is also
                // looked at after every node poll: a node with room takes it at once instead of
                // it waiting in GitHub's queue behind MASON's own cap.
                let hop = spec
                    .place
                    .as_ref()
                    .filter(|_| crate::hostedcheck::node_hop(d, spec).is_some())
                    .map(|(_, s)| crate::sched::HopTarget {
                        project: self.project().id.clone(),
                        task: None,
                        suite: Arc::new((**s).clone()),
                    });
                let lease =
                    match self.hold_hopping(def, hold_needs(Default::default(), u), true, hop) {
                        Err(e) if e == crate::remote::OWNER_STOPPED => {
                            return Ok(self.stopped_check())
                        }
                        r => r?,
                    };
                (
                    None,
                    lease.map_or_else(crate::remote::Grant::attached, crate::remote::Grant::of),
                )
            }
            // A coordinator holds nothing of this Mac for a run: it waits for a node or GitHub.
            None if crate::place::coordinator_only(d) => (None, crate::remote::Grant::attached()),
            None => (
                match self.hold(def, local, true) {
                    Err(e) if e == crate::remote::OWNER_STOPPED => return Ok(self.stopped_check()),
                    r => r?,
                },
                crate::remote::Grant::attached(),
            ),
        };
        // A batch reopened in its first verification keeps what a check of it finished before
        // the restart, instead of running it again (#2992).
        let batch = self.batch_id.load(std::sync::atomic::Ordering::SeqCst);
        let reopened = self.d.landing.lock().green_reuse.contains(&batch);
        if let Some(o) = crate::hostedcheck::kept_result(d, spec, reopened) {
            let text = format!(
                "{}: result kept from before the restart (run {})",
                spec.label, o.id
            );
            self.say(&format!("batch #{batch}: {text}"));
            let note = format!("reopened batch: {text}");
            let _ = self.d.store.append_batch_note(batch, &note);
            let mut g = self.sub_notes.lock().unwrap_or_else(|e| e.into_inner());
            if !g.contains(&note) {
                g.push(note);
            }
            drop(g);
            drop(grant);
            drop(lease);
            return Ok(o);
        }
        let out = crate::hostedcheck::run_observed(d, spec, None, &grant, &|message| {
            self.say(message);
            self.alive(crate::node_exec::poll_interval().as_secs().max(1));
        });
        drop(grant);
        drop(lease);
        self.point("check_finished");
        out
    }

    /// What a check's wait gives when the owner pressed Land now or Force on a member: the check
    /// was withdrawn before it ran (#2536), recorded as stopped like a run cut short.
    fn stopped_check(&self) -> crate::hostedcheck::CheckOutcome {
        let why = if self.link.abandoned().is_some() {
            "abandoned by the owner: requeue"
        } else if self.cap_hit() {
            "the cause hunt is out of time (on_red.cause_cap)"
        } else if self.departed() {
            "a member left the batch (canceled or retried): the rest verify again"
        } else if !self.land_now_split().is_empty() {
            "land now by the owner on one member: it lands alone, the rest are verified again"
        } else if self.forced() {
            "force by the owner: requeue for separate verification"
        } else {
            "land now by the owner: the remaining tests run after the merge"
        };
        crate::hostedcheck::CheckOutcome {
            passed: false,
            timed_out: false,
            output: String::new(),
            full: String::new(),
            id: String::new(),
            stopped: Some(why.into()),
            phase: None,
            reused: None,
        }
    }

    /// The batch as the owner of its broker requests, ranked as its first task (`None`: no
    /// member). `watch`: a wait ends if all the batch's tasks have left the landing step.
    fn owner(
        &self,
        def: &mason_definition::Definition,
        watch: bool,
    ) -> Result<Option<crate::remote::BatchOwner>, String> {
        let Some(first) = self.member_tasks.first().copied() else {
            return Ok(None);
        };
        let step = def
            .steps
            .iter()
            .find(|s| s.kind == mason_definition::StepType::Landing)
            .map_or_else(String::new, |s| s.name.clone());
        let rank = match self
            .d
            .world()
            .ok()
            .and_then(|w| w.tasks.get(&first).cloned())
        {
            // Whatever the first task's step is, the batch's own requests are a landing's: first
            // in line for runner units and node slots, ahead of task test steps and checks.
            Some(t) => self.d.rank_for(&t, def, &step).landing(),
            None => return Err("the batch's first task is gone".into()),
        };
        Ok(Some(crate::remote::BatchOwner {
            task: first,
            rank,
            tasks: self.member_tasks.clone(),
            runs: self.member_runs.clone(),
            watch,
            project: self.project().id.clone(),
            kept: *self.kept.lock().unwrap_or_else(|e| e.into_inner()),
        }))
    }

    /// Of `names`, the suites that run on this machine and the ones bound for GitHub, decided
    /// as a suite's run decides where it goes (`remote::suite_goes_remote`, s943). A suite bound
    /// for GitHub holds nothing here while it is out; if it comes back, or runs a baseline or a
    /// build here, it takes its slots then, as the batch.
    fn by_placement(
        &self,
        def: &mason_definition::Definition,
        names: &[String],
    ) -> (Vec<String>, Vec<String>) {
        let mut here = vec![];
        let mut there = vec![];
        for n in names {
            let remote = def.testing.suite(n).is_some_and(|s| {
                crate::remote::suite_goes_remote(&self.d, &self.project().id, None, s)
            });
            if remote {
                there.push(n.clone());
            } else {
                here.push(n.clone());
            }
        }
        (here, there)
    }

    /// Hold the slots of the suites of `names` that run on this machine, and say what the lease
    /// holds, for `suites::run_over`/`run_alone` (s943).
    fn hold_suites(
        &self,
        def: &mason_definition::Definition,
        names: &[String],
        watch: bool,
    ) -> Result<(Option<crate::sched::Lease>, crate::suites::BatchCover), String> {
        let (here, there) = self.by_placement(def, names);
        let needs = suites_needs(def, &here);
        // A suite bound for GitHub takes no slot of this machine (#818), and the lease holds no
        // runner unit for it: it asks the broker for the units of its jobs (its shards, and
        // `gha-macos` on a macOS runner) at the batch's landing rank when it comes to run, and
        // that request may move to a node's unit while it waits (`BatchCover::runner_lease`).
        let project = self.project().id.clone();
        let bound = there.iter().any(|n| {
            def.testing.suite(n).is_some_and(|s| {
                matches!(
                    crate::remote::run_place(
                        &self.d,
                        &project,
                        None,
                        Some(s),
                        &s.command,
                        crate::remote::Kind::Suite,
                    ),
                    crate::remote::RunPlace::GitHub { .. }
                )
            })
        });
        let lease = self.hold(def, needs.clone(), watch)?;
        let cover = crate::suites::BatchCover {
            owner: self.owner(def, watch)?.map(Arc::new),
            held: (lease.is_some() || bound).then_some(needs),
            pool: None,
        };
        Ok((lease, cover))
    }

    /// How many tests the ledger has excused of the red round's red so far, reading it again
    /// if it was written (s3879). 0 outside a red round.
    fn ledger_excused(&self) -> usize {
        self.rejudge
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_mut()
            .map_or(0, |j| j.refresh(&self.d.store))
    }

    /// The ledger has come to hold every red test of the round.
    fn ledger_cleared(&self) -> bool {
        self.ledger_excused() > 0
            && self
                .rejudge
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_ref()
                .is_some_and(|j| j.cleared())
    }

    /// Start judging `vr`, a red that is the batch's to explain, against ledger writes from
    /// `epoch` on. A red that is not a matter of named tests (the build floor, CI, a timeout)
    /// is not judged again.
    fn rejudge_start(
        &self,
        def: &mason_definition::Definition,
        vr: &crate::suites::OverRun,
        members: Vec<u64>,
        epoch: u64,
    ) {
        use std::sync::atomic::Ordering::SeqCst;
        let named = !self.ev.floor_red.load(SeqCst)
            && !self.ev.real_ci_red.load(SeqCst)
            && !self.ci_infra_now()
            && vr.timed_out.is_empty()
            && vr.unfinished.is_empty();
        let project_test = self.legacy_cmd(def).map(|c| c.test);
        let stopped_early = vr.failed.iter().any(|n| {
            def.testing.suite(n).is_some_and(|s| {
                crate::suites::stops_at_first_failure(s, project_test.as_deref())
            })
        });
        *self.rejudge.lock().unwrap_or_else(|e| e.into_inner()) = named.then(|| {
            crate::landing_rejudge::Rejudge::new(vr, members, epoch, stopped_early)
        });
    }

    /// Take out of `vr` what the ledger has come to hold. `None` when that is nothing new, else
    /// the note's line, whether no red is left, and whether a red suite had stopped at its
    /// first failing binary.
    fn rejudge_red(&self, vr: &mut crate::suites::OverRun) -> Option<(String, bool, bool)> {
        let mut g = self.rejudge.lock().unwrap_or_else(|e| e.into_inner());
        let j = g.as_mut()?;
        j.refresh(&self.d.store);
        j.apply(vr)
            .then(|| (j.line(), j.cleared(), j.stopped_early))
    }

    /// Did a split stop for an update before it had an answer? Clears the mark.
    fn take_pin_cut(&self) -> bool {
        self.pin_cut
            .swap(false, std::sync::atomic::Ordering::SeqCst)
    }

    /// An update is waiting to take over: a batch between runs stops at the next boundary
    /// with its results kept (s705).
    fn yield_now(&self) -> bool {
        // A forced member also ends the batch here: it queues again and the member lands alone.
        if self.forced() || self.d.landing.holds_batch_work(self.pid) {
            self.yielded
                .store(true, std::sync::atomic::Ordering::SeqCst);
            true
        } else {
            self.yielded.load(std::sync::atomic::Ordering::SeqCst)
        }
    }

    /// What an earlier run found over exactly this base, these task heads and this filter.
    /// A red is reused until the owner retries a task in it or presses Land now on one
    /// (`http::forget_red_runs`, decision 0962), so a truly red task does not run again by
    /// itself; a green only when `reuse_green` (a split's subsets, whose answer only blames,
    /// never lets anything land).
    fn cached_run(
        &self,
        base: &str,
        key: &str,
        filter: &str,
        reuse_green: bool,
    ) -> Option<crate::suites::OverRun> {
        let (green, detail) = self
            .d
            .store
            .batch_run(&self.project().id, base, key, filter)
            .ok()??;
        if green && !reuse_green {
            return None;
        }
        // While a freeze has a fix task, the fix's batch is judged afresh (#2918).
        if !red_reusable(freeze_fix_of(&self.d.store, &self.project().id)) && !green {
            return None;
        }
        let v: serde_json::Value = serde_json::from_str(&detail).ok()?;
        // An infra-only red proved nothing (decision 2595); rows an older daemon kept are
        // refused too, by the flag or by their notes.
        if !green
            && (v["ci_infra"].as_bool().unwrap_or(false)
                || v["notes"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|s| s.as_str())
                    .any(|s| s.contains("infra only")))
        {
            return None;
        }
        let strs = |x: &serde_json::Value| -> Vec<String> {
            x.as_array()
                .into_iter()
                .flatten()
                .filter_map(|s| s.as_str().map(String::from))
                .collect()
        };
        let r = crate::suites::OverRun {
            green,
            failed: strs(&v["failed"]).into_iter().collect(),
            notes: strs(&v["notes"]),
            failing: v["failing"]
                .as_object()
                .into_iter()
                .flatten()
                .map(|(k, x)| (k.clone(), strs(x)))
                .collect(),
            unfinished: Default::default(),
            // A run the network stopped is never kept (it is a service error).
            network: None,
            timed_out: strs(&v["timed_out"]).into_iter().collect(),
            cut_logs: Default::default(),
            passed: Default::default(),
            test_report: red_tests::Report {
                reds: serde_json::from_value(v["test_report"]["reds"].clone()).unwrap_or_default(),
                passes: serde_json::from_value(v["test_report"]["passes"].clone())
                    .unwrap_or_default(),
                rerun_system: serde_json::from_value(v["test_report"]["rerun_system"].clone())
                    .unwrap_or_default(),
                ..Default::default()
            },
        };
        self.ev.floor_red.store(
            v["floor"].as_bool().unwrap_or(false),
            std::sync::atomic::Ordering::SeqCst,
        );
        self.ev.real_ci_red.store(
            v["real_ci"].as_bool().unwrap_or(false),
            std::sync::atomic::Ordering::SeqCst,
        );
        *self.ev.lint_files.lock().unwrap_or_else(|e| e.into_inner()) = strs(&v["lint"]);
        self.reused
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Some(r)
    }

    /// Keep what a run found, unless the run failed for a reason of the service.
    fn keep_run(&self, base: &str, key: &str, filter: &str, r: &crate::suites::OverRun) {
        if self.ev.service_error
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some()
        {
            return;
        }
        // Runs stopped because the batch ahead did not hold proved nothing; nor do runs stopped
        // because a member was forced.
        if self.superseded().is_some() || self.forced() {
            return;
        }
        // A CI red in which every failed job was infrastructure proved nothing either.
        if !r.green && self.ci_infra_now() {
            return;
        }
        let mut test_report = r.test_report.clone();
        if filter.starts_with("split") || filter.starts_with("rerun|") {
            let batch = self.batch_id.load(std::sync::atomic::Ordering::SeqCst);
            test_report.retain_passes(&red_tests::read(&self.d.store, batch));
        } else {
            test_report.passes.clear();
        }
        let detail = serde_json::json!({
            "test_report": {
                "reds": test_report.reds,
                "passes": test_report.passes,
                "rerun_system": test_report.rerun_system,
            },
            "failed": r.failed,
            "notes": r.notes,
            "failing": r.failing,
            "timed_out": r.timed_out,
            "floor": self.ev.floor_red.load(std::sync::atomic::Ordering::SeqCst),
            "real_ci": self.ev.real_ci_red.load(std::sync::atomic::Ordering::SeqCst),
            "lint": *self.ev.lint_files.lock().unwrap_or_else(|e| e.into_inner()),
        })
        .to_string();
        let _ = self.d.store.put_batch_run(
            &self.project().id,
            base,
            key,
            filter,
            r.green,
            &detail,
            now_ms(),
        );
    }

    /// [`Runner::verify`], through the kept results of the batch's earlier runs.
    #[allow(clippy::too_many_arguments)]
    fn verify_kept(
        &self,
        def: &mason_definition::Definition,
        suites: &[String],
        wt: &Path,
        base: &str,
        log_dir: &Path,
        prefix: &str,
        key: &str,
        filter: &str,
    ) -> crate::suites::OverRun {
        // A batch reopened after a restart may reuse its own green first verification over the
        // same tree (#2033); nothing else reuses a green here.
        let batch = self.batch_id.load(std::sync::atomic::Ordering::SeqCst);
        // The mark holds for every suite and tier of that first verification; `run` clears it
        // when the verification is over (#2616).
        let unchanged_definition = definition_selection::unchanged_definition(wt, base, "HEAD");
        let again = self.d.landing.lock().green_reuse.contains(&batch);
        if let Some(r) = unchanged_definition
            .then(|| self.cached_run(base, key, filter, again))
            .flatten()
        {
            let text = format!(
                "reusing the {} result of an earlier run over the same tree",
                if r.green { "green" } else { "red" }
            );
            self.say(&format!("batch #{batch}: {text}"));
            if again {
                let note = format!("reopened batch: {text}");
                let _ = self.d.store.append_batch_note(batch, &note);
                let mut g = self.sub_notes.lock().unwrap_or_else(|e| e.into_inner());
                if !g.contains(&note) {
                    g.push(note);
                }
            }
            return r;
        }
        let r = self.verify(def, suites, wt, base, log_dir, prefix);
        self.keep_run(base, key, filter, &r);
        r
    }

    /// What the round that just split a red batch on its failing tests (`alone`) leaves for the
    /// next round (#2262), with the reason when its run vouches for nothing beyond what it ran.
    #[allow(clippy::too_many_arguments)]
    fn split_carry(
        &self,
        def: &mason_definition::Definition,
        vr: &crate::suites::OverRun,
        alone: Option<&BTreeMap<String, Vec<String>>>,
        asm: &Assembled,
        suites: &[String],
        tested: &HashMap<u64, String>,
        active: &[BatchTask],
        early: &[u64],
        early_commits: &[String],
    ) -> SplitCarry {
        let project_test = self.legacy_cmd(def).map(|t| t.test);
        let why_not = if !vr.unfinished.is_empty() || !vr.timed_out.is_empty() {
            Some("a suite of the red round ran out of time".to_string())
        } else if self.ev.floor_red.load(std::sync::atomic::Ordering::SeqCst) {
            Some("the red round's build floor was red".to_string())
        } else if alone.is_none() {
            Some("the red round was not red only in named tests the bisect ran alone".to_string())
        } else if self.ev.real_ci_red.load(std::sync::atomic::Ordering::SeqCst) {
            Some("CI reported a real failure in the red round".to_string())
        } else {
            vr.failed
                .iter()
                .find(|n| {
                    def.testing.suite(n).is_some_and(|s| {
                        crate::suites::stops_at_first_failure(s, project_test.as_deref())
                    })
                })
                .map(|n| {
                    format!(
                        "{n} stops at its first failing test binary, so the red round did not run all of its tests"
                    )
                })
        };
        let mut rest: Vec<(u64, String)> = active
            .iter()
            .map(|t| (t.id, tested.get(&t.id).cloned().unwrap_or_default()))
            .collect();
        rest.sort();
        SplitCarry {
            base_tip: asm.base_tip.clone(),
            tested_head: asm.head.clone(),
            rest,
            suites: suites.to_vec(),
            failing: alone.cloned().unwrap_or_default(),
            why_not,
            early: early.to_vec(),
            early_commits: early_commits.to_vec(),
        }
    }

    /// Is every commit between the red round's base and `tip` (first-parent) a landing of an
    /// early half of this batch (#2775)? Any other movement of the base is not.
    fn base_moved_only_by_early(&self, c: &SplitCarry, tip: &str) -> bool {
        if c.early_commits.is_empty() {
            return false;
        }
        let range = format!("{}..{tip}", c.base_tip);
        let Ok(out) = git::run(
            &self.project().path,
            &["rev-list", "--first-parent", &range],
        ) else {
            return false;
        };
        let commits: Vec<&str> = out.lines().filter(|l| !l.is_empty()).collect();
        if commits.is_empty() {
            return false;
        }
        commits.iter().all(|k| {
            c.early_commits
                .iter()
                .any(|e| e == k || (e.len() >= 7 && k.starts_with(e.as_str())))
        })
    }

    /// The re-check of the round after a split (#2262), or why this round verifies the union's
    /// whole pick instead. It narrows only when the base and the remaining tasks' heads are the
    /// ones the red round tested, its run finished with no red but the tests the bisect ran
    /// alone, and every batch-tier suite has a pick over what the parked tasks changed.
    #[allow(clippy::too_many_arguments)]
    fn plan_split_delta(
        &self,
        c: SplitCarry,
        def: &mason_definition::Definition,
        suites: &[String],
        wt: &Path,
        asm: &Assembled,
        active: &[BatchTask],
    ) -> Result<DeltaPlan, String> {
        if let Some(why) = c.why_not {
            return Err(why);
        }
        let mut moved_by = String::new();
        if asm.base_tip != c.base_tip {
            if !self.base_moved_only_by_early(&c, &asm.base_tip) {
                return Err("the base moved since the red round".into());
            }
            moved_by = c
                .early
                .iter()
                .map(|t| format!("#{t}"))
                .collect::<Vec<_>>()
                .join(", ");
        }
        let mut now: Vec<(u64, String)> = active.iter().map(|t| (t.id, t.head.clone())).collect();
        now.sort();
        if now != c.rest {
            return Err(
                "the remaining tasks are not the ones the red round tested, at the same heads"
                    .into(),
            );
        }
        let paths = definition_selection::paths_between(wt, &asm.base_tip, &asm.head);
        if self
            .definition_impact(wt, paths, &asm.base_tip, &asm.head)
            .changed_definition()
        {
            return Err("the batch changes the definition".into());
        }
        let Some(tier) = self.cfg.batch_suites() else {
            return Err("the project has no batch tier".into());
        };
        let mut picks = BTreeMap::new();
        let mut groups = 0usize;
        for name in suites.iter().filter(|s| tier.contains(s)) {
            if !c.suites.contains(name) {
                return Err(format!("{name} did not run in the red round"));
            }
            let Some(suite) = def.testing.suite(name) else {
                continue;
            };
            let medians = self
                .d
                .store
                .target_medians(&self.project().id, &suite.name)
                .ok();
            match crate::suites::narrow_for_split_delta(
                def,
                suite,
                wt,
                &c.tested_head,
                medians.as_ref(),
            ) {
                Ok(crate::suites::DeltaPick::Run(s, _, n)) => {
                    groups += n;
                    picks.insert(name.clone(), Some(*s));
                }
                Ok(crate::suites::DeltaPick::Nothing(_)) => {
                    picks.insert(name.clone(), None);
                }
                Err(why) => return Err(format!("{name}: {why}")),
            }
        }
        let files = git::run(wt, &["diff", "--name-only", "HEAD", &c.tested_head])
            .map(|d| d.lines().filter(|l| !l.is_empty()).count())
            .map_err(|e| e.to_string())?;
        let red: usize = c
            .failing
            .values()
            .map(|v| v.iter().collect::<BTreeSet<_>>().len())
            .sum();
        let summary = if groups == 0 {
            format!(
                "re-check narrowed to the {red} red test(s) alone: no test reads the parked tasks' {files} file(s)"
            )
        } else {
            format!(
                "re-check narrowed to {groups} test groups over the parked tasks' {files} file(s), plus the {red} red test(s)"
            )
        };
        let summary = if moved_by.is_empty() {
            summary
        } else {
            format!("{summary}: the base moved only by {moved_by} from this batch")
        };
        Ok(DeltaPlan {
            tested_head: c.tested_head,
            picks,
            failing: c.failing,
            summary,
        })
    }

    /// Run the re-check after a split (#2262) over the remaining union: the red tests alone
    /// first, then the round's verification with each batch-tier suite narrowed to its pick over
    /// what the parked tasks changed (lint, the other tiers and CI as in any round). Kept under a
    /// `split-delta|` filter: never reused as a round's whole verification.
    #[allow(clippy::too_many_arguments)]
    fn verify_split_delta(
        &self,
        def: &mason_definition::Definition,
        suites: &[String],
        wt: &Path,
        base: &str,
        log_dir: &Path,
        prefix: &str,
        key: &str,
        plan: &DeltaPlan,
    ) -> crate::suites::OverRun {
        let filter =
            split_delta_filter(suites, &plan.tested_head, &plan.failing, self.narrow_tag());
        let batch = self.batch_id.load(std::sync::atomic::Ordering::SeqCst);
        if let Some(r) = self.cached_run(base, key, &filter, false) {
            self.say(&format!(
                "batch #{batch}: reusing the red result of an earlier re-check over the same tree"
            ));
            return r;
        }
        let red = self.run_alone(
            def,
            &plan.failing,
            wt,
            log_dir,
            &format!("{prefix}-red"),
            true,
            false,
        );
        let mut r = if red.green {
            *self.split_delta.lock().unwrap_or_else(|e| e.into_inner()) = Some(plan.picks.clone());
            let _g = DeltaGuard(&self.split_delta);
            self.verify(def, suites, wt, base, log_dir, prefix)
        } else {
            red
        };
        r.notes.insert(0, plan.summary.clone());
        self.keep_run(base, key, &filter, &r);
        r
    }

    fn take_service_error(&self) -> Option<String> {
        self.ev.service_error
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
    }

    // ---- the outside: candidate refs, CI, pull requests ---------------------------------

    fn remote(&self) -> Result<String, String> {
        self.project()
            .remote
            .clone()
            .ok_or_else(|| "the project has no remote".to_string())
    }

    /// Push the worktree's HEAD to a branch of its own on the remote (never
    /// forced) and remember it, so that a crash cannot leave it behind unseen.
    ///
    /// The commit is the one the caller verified, not whatever `HEAD` is now: if a suite moved
    /// `HEAD`, the push is refused rather than testing (and merging) an unverified commit.
    fn push_candidate(
        &self,
        wt: &Path,
        sha: &str,
        kind: &str,
        name: &str,
    ) -> Result<(String, u64), String> {
        let remote = self.remote()?;
        let batch = self.batch_id.load(std::sync::atomic::Ordering::SeqCst);
        let now_head = git::rev_parse(wt, "HEAD").map_err(|e| e.to_string())?;
        if now_head != sha {
            return Err(format!(
                "the worktree's HEAD moved from {sha} to {now_head} while the batch was verified: nothing was pushed"
            ));
        }
        let sha = sha.to_string();
        let id = self
            .d
            .store
            .add_ref(batch, &self.project().id, kind, name, None, now_ms())
            .map_err(|e| e.to_string())?;
        // A push that cannot reach GitHub at all (no DNS, no route) is the network's fault, not
        // the code's: wait it out like any other outage before failing the landing.
        let key = self.alert_key("service");
        let pushed = retry_outage(
            || {
                if self.d.is_shutting_down() {
                    return Err("the daemon is stopping".into());
                }
                git::run(
                    wt,
                    &[
                        "push",
                        "--porcelain",
                        &remote,
                        &format!("{sha}:refs/heads/{name}"),
                    ],
                )
                .map_err(|e| {
                    let e = e.to_string();
                    if is_network_unreachable(&e) {
                        format!("{}{e}", crate::hostedcheck::OUTAGE_PREFIX)
                    } else {
                        e
                    }
                })
            },
            |waited, why| {
                self.d.landing.raise(
                    self.pid,
                    &key,
                    "landing",
                    &format!(
                        "{}: waiting for the network to push {name}: {why} (waited {waited} s)",
                        self.project().id
                    ),
                );
                self.alive(OUTAGE_STEP_S);
            },
            // The ladder counts in steps of `OUTAGE_STEP_S`; `outage_step` is what one takes.
            |s| {
                let steps = u32::try_from(s / OUTAGE_STEP_S).unwrap_or(u32::MAX);
                self.d
                    .wait_for_shutdown(self.d.cfg.outage_step.saturating_mul(steps));
            },
        );
        self.d.landing.clear(self.pid, &key);
        pushed.map_err(|e| {
            let e = e
                .strip_prefix(crate::hostedcheck::OUTAGE_PREFIX)
                .unwrap_or(&e);
            format!("could not push {name}: {e}")
        })?;
        self.point(&format!("{kind}_pushed"));
        Ok((sha, id))
    }

    /// [`cancel_runs`] with the project's CI; nothing without a `[ci]` section.
    fn cancel_ci(&self, run: &str, git_ref: &str) -> usize {
        self.ci
            .as_ref()
            .map_or(0, |(ci, _)| cancel_runs(ci.as_ref(), run, git_ref))
    }

    /// Give up on a pull request's checks: close it, cancel their runs, delete its branch.
    /// Returns how many runs were cancelled.
    fn abandon_pr(&self, number: u64, branch: &str, ref_id: u64) -> usize {
        if let Some(host) = &self.host {
            let _ = host.close_pr(number);
        }
        let n = self.cancel_ci("", branch);
        self.drop_candidate(branch, ref_id);
        n
    }

    fn drop_candidate(&self, name: &str, ref_id: u64) {
        if let Ok(remote) = self.remote() {
            let repo = &self.project().path;
            if !delete_ref(&self.d, repo, &remote, name, self.backoff()) {
                return;
            }
        }
        let _ = self.d.store.remove_ref(ref_id);
    }

    // ---- the network (#1185) ------------------------------------------------------------

    fn offline_why(&self) -> Option<String> {
        let g = self.offline.lock().unwrap_or_else(|e| e.into_inner());
        g.as_ref().map(|(why, _)| why.clone())
    }

    /// The batch cannot go on without the network: it is held when it ends, for `wait`.
    fn go_offline(&self, why: String, wait: Duration) {
        self.offline
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_or_insert((why, wait));
    }

    /// The waits between tries: none once the batch is already stopping for the network.
    fn backoff(&self) -> &[Duration] {
        if self.offline_why().is_some() {
            &[]
        } else {
            &self.d.cfg.network_backoff
        }
    }

    /// A git call to the remote, tried again after each wait while the network fails.
    fn retried<T>(&self, op: impl FnMut() -> Result<T, git::GitError>) -> Result<T, git::GitError> {
        crate::net::retry(
            self.backoff(),
            std::thread::sleep,
            |e| {
                self.d.net.note(now_ms(), 0);
                self.say(&format!("waiting for the network: {e}"));
            },
            op,
        )
    }

    /// [`Runner::retried`], for a call the batch cannot go on without: when the waits are used
    /// up and it is still the network, the batch is held.
    fn over_network<T>(
        &self,
        op: impl FnMut() -> Result<T, git::GitError>,
    ) -> Result<T, git::GitError> {
        let r = self.retried(op);
        if let Err(e) = &r {
            let text = e.to_string();
            if crate::net::is_network(&text) {
                self.go_offline(text, self.d.cfg.network_probe);
            }
        }
        r
    }

    /// A read of the CI service, tried again after each wait while the network fails. When the
    /// waits are used up and it is still the network, the batch is held (no failure charged)
    /// and it resumes when the network is back.
    ///
    /// A rate limit is waited out as [`Runner::ask`] does it (#3801): for as long as the
    /// service says, else backing off, with the batch's `service` alert up. The wait ends on
    /// shutdown, on a superseded batch and `timeout_s` after `started`, and then the rate
    /// limit is returned. Any other error is returned as it is.
    fn ci_read<T>(
        &self,
        started: Instant,
        timeout_s: u64,
        poll_s: u64,
        mut op: impl FnMut() -> Result<T, mason_adapter_api::service::ApiError>,
    ) -> Result<T, mason_adapter_api::service::ApiError> {
        use mason_adapter_api::service::ErrorKind;
        let mut poller = Poller::new(poll_s);
        let key = self.alert_key("service");
        let mut waited = false;
        let r = loop {
            let r = crate::net::retry(
                self.backoff(),
                std::thread::sleep,
                |e| {
                    self.d.net.note(now_ms(), 0);
                    self.say(&format!("waiting for the network: {e}"));
                },
                &mut op,
            );
            let e = match r {
                Err(e) if matches!(e.kind, ErrorKind::RateLimited { .. }) => e,
                other => break other,
            };
            let now = started.elapsed().as_secs();
            if self.d.is_shutting_down() || now > timeout_s || self.superseded().is_some() {
                break Err(e);
            }
            let PollEvent::Backoff { until, why } = self.observe_failed(&mut poller, now, e.clone())
            else {
                break Err(e);
            };
            // Never asleep much past the time the wait gives up.
            let wait = until.saturating_sub(now).min(timeout_s - now + 1);
            let text = format!(
                "{}: CI runs read: {why}; trying again",
                self.project().id
            );
            self.d.landing.raise(self.pid, &key, "landing", &text);
            self.d.poke();
            waited = true;
            self.alive(wait);
            self.nap(wait);
        };
        if waited {
            self.d.landing.clear(self.pid, &key);
        }
        if let Err(e) = &r {
            if crate::net::is_network(&e.detail) {
                self.go_offline(e.detail.clone(), self.d.cfg.network_probe);
            }
        }
        r
    }

    /// A run whose suite could not reach the network proves nothing: the batch is held.
    fn heed_network(&self, r: &crate::suites::OverRun) {
        if let Some(why) = &r.network {
            self.go_offline(why.clone(), self.d.cfg.network_suite_hold);
            self.fail_service(why.clone());
        }
    }

    fn next_n(&self) -> u64 {
        self.runs.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
    }

    fn alert_key(&self, what: &str) -> String {
        format!(
            "{what}:b{}",
            self.batch_id.load(std::sync::atomic::Ordering::SeqCst)
        )
    }

    /// Sleep, but not through a daemon that is gone.
    fn nap(&self, secs: u64) {
        self.d.wait_for_shutdown(Duration::from_secs(secs.max(1)));
    }

    /// Ask until a service answers with something final. A transient failure backs
    /// off; a permanent one raises attention at once and ends the wait. A superseded
    /// stacked batch stops waiting: its answer would be thrown away.
    fn ask<T>(
        &self,
        what: &str,
        started: Instant,
        timeout_s: u64,
        poll_s: u64,
        mut f: impl FnMut() -> Result<Option<T>, mason_adapter_api::service::ApiError>,
    ) -> Result<T, String> {
        let mut poller = Poller::new(poll_s);
        let key = self.alert_key("service");
        loop {
            if self.d.is_shutting_down() {
                return Err("the daemon is stopping".into());
            }
            if started.elapsed().as_secs() > timeout_s {
                return Err(format!("{what}: still not finished after {timeout_s} s"));
            }
            if self.superseded().is_some() {
                return Err(format!("{what}: not waited for (superseded)"));
            }
            let now = started.elapsed().as_secs();
            match f() {
                Ok(Some(v)) => {
                    self.d.landing.clear(self.pid, &key);
                    return Ok(v);
                }
                Ok(None) => {
                    self.d.landing.clear(self.pid, &key);
                    self.alive(poll_s);
                    poller.observe(now, Observed::Unchanged);
                    self.nap(poll_s);
                }
                Err(e) => match self.observe_failed(&mut poller, now, e) {
                    PollEvent::Stopped { why } => {
                        let text = format!("{}: {what}: {why}", self.project().id);
                        self.d.landing.raise(self.pid, &key, "landing", &text);
                        self.d.poke();
                        return Err(text);
                    }
                    PollEvent::Backoff { until, why } => {
                        self.d.landing.raise(
                            self.pid,
                            &key,
                            "landing",
                            &format!("{}: {what}: {why}; trying again", self.project().id),
                        );
                        self.nap(until.saturating_sub(now));
                    }
                    _ => {}
                },
            }
        }
    }

    /// [`Poller::observe`] of a failed read; a network error is noted in the outage record.
    fn observe_failed(
        &self,
        poller: &mut Poller,
        now: u64,
        e: mason_adapter_api::service::ApiError,
    ) -> PollEvent {
        if crate::net::is_network(&e.detail) {
            self.d.net.note(now_ms(), 0);
        }
        poller.observe(now, Observed::Failed(e))
    }

    /// Record one look at a pending run and raise or clear the "CI has not changed" alert.
    /// `at` is (CI branch, run id, run URL or empty).
    ///
    /// A run that shows no job at all for the stretch (s1610) is treated the same way; `empty`
    /// is told apart by the caller from `detail` for its note.
    ///
    /// A run none of whose jobs has a runner (s1470) is told apart. While the batch has not
    /// re-dispatched, no alert is raised and the answer is `true`: the caller dispatches the
    /// run again. After that the alert is raised under a key no diagnosis reads
    /// (`ci-stuck-outside`), because the cause is outside the code and the owner decides.
    #[allow(clippy::too_many_arguments)]
    fn watch_stuck(
        &self,
        looks: &mut Vec<mason_core::ci_stuck::Look>,
        key: &str,
        now_s: u64,
        after_s: u64,
        at: (&str, &str, &str),
        detail: &[CiRunJobs],
        finished: bool,
    ) -> bool {
        use mason_core::ci_stuck::{
            never_started, no_runner, span, stuck_for, waiting_for_runner, Look,
        };
        let mut sum = CiJobCounts::default();
        for w in detail {
            sum.merge(&w.jobs);
        }
        let mut names = sum.running_names.clone();
        names.sort();
        let signature = format!(
            "q{} r{} ok{} bad{} {}",
            sum.queued,
            sum.running,
            sum.succeeded,
            sum.failed,
            names.join("|")
        );
        // No job detail at all: the run is pending, so something is unfinished. Runs that are
        // over while the verdict waits (`finished`) are a wait that went wrong all the same.
        let unfinished = finished || sum.total == 0 || sum.queued + sum.running > 0;
        // Only the stretch of the last signature matters: keep its first and latest look.
        if looks.last().is_some_and(|l| l.signature != signature) {
            looks.clear();
        }
        looks.push(Look {
            at_s: now_s,
            signature,
            unfinished,
        });
        if looks.len() > 2 {
            let (first, last) = (looks[0].clone(), looks[looks.len() - 1].clone());
            *looks = vec![first, last];
        }
        let outside_key = self.alert_key("ci-stuck-outside");
        let Some(quiet) = stuck_for(looks, after_s) else {
            self.d.landing.clear(self.pid, key);
            self.d.landing.clear(self.pid, &outside_key);
            return false;
        };
        let workflows: Vec<(u64, u64)> = detail
            .iter()
            .map(|w| (w.jobs.total, w.jobs.queued))
            .collect();
        let empty = never_started(&workflows);
        let waiting = waiting_for_runner(&workflows, sum.running);
        // A runner pool at its ceiling is a wait, not a fault (#1656): the alert names the pool,
        // no diagnosis reads its key, and nothing is dispatched again.
        if waiting {
            if let Some(pool) = self.d.broker.runner_pool_full() {
                let (branch, run, url) = at;
                let batch = self.batch_id.load(std::sync::atomic::Ordering::SeqCst);
                let page = if url.is_empty() { run } else { url };
                let text = format!(
                    "{}: batch {batch}: CI on {branch} ({page}) has not changed for {}: {} queued, no runner yet; {pool}; MASON keeps waiting: the cause is outside the code",
                    self.project().id,
                    span(quiet - quiet % after_s),
                    sum.queued
                );
                self.d.landing.clear(self.pid, key);
                self.d
                    .landing
                    .raise(self.pid, &outside_key, "landing", &text);
                self.d.poke();
                return false;
            }
        }
        let starved = no_runner(&workflows) || empty || waiting || finished;
        let again = self
            .redispatched
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some();
        if starved && !again {
            self.d.landing.clear(self.pid, key);
            return true;
        }
        let (branch, run, url) = at;
        let jobs = if finished {
            "every run of it is finished but the verdict still waits".to_string()
        } else if sum.total == 0 {
            "the CI gave no job detail".to_string()
        } else {
            let mut parts = vec![];
            if sum.running > 0 {
                parts.push(format!(
                    "{} running ({})",
                    sum.running,
                    sum.running_names.join(", ")
                ));
            }
            if sum.queued > 0 {
                parts.push(format!("{} queued, no runner yet", sum.queued));
            }
            parts.join("; ")
        };
        let batch = self.batch_id.load(std::sync::atomic::Ordering::SeqCst);
        let page = if url.is_empty() { run } else { url };
        let help = if url.is_empty() {
            "see `mason landing`"
        } else {
            "`gh run cancel <id>` for the run, or `mason landing` for the batch"
        };
        let text = format!(
            "{}: batch {batch}: CI on {branch} ({page}) has not changed for {}: {jobs}; {help}",
            self.project().id,
            // In steps of `stuck_after`, so the text (and any announcement of it) holds still.
            span(quiet - quiet % after_s)
        );
        let (key, other, text) = if starved {
            let text = if empty {
                format!(
                    "{text}; CI never started: already dispatched again once, so MASON leaves it to you: the cause is outside the code"
                )
            } else {
                format!(
                    "{text}; already dispatched again once, so MASON leaves it to you: the cause is outside the code"
                )
            };
            (outside_key.as_str(), key, text)
        } else {
            (key, outside_key.as_str(), text)
        };
        self.d.landing.clear(self.pid, other);
        self.d.landing.raise(self.pid, key, "landing", &text);
        self.d.poke();
        false
    }

    /// One poll's verdict, for the "CI finished but the verdict still waits" alert (#2611): the
    /// second Pending poll in a row with every run over raises it under its own key
    /// (`ci-held`, apart from `ci-stuck` and `ci-stuck-outside`) and logs it once; any other
    /// poll clears it. Reporting only: the verdict is not read or changed here.
    #[allow(clippy::too_many_arguments)]
    fn note_held(
        &self,
        key: &str,
        polls: &std::cell::Cell<u32>,
        logged: &std::cell::Cell<bool>,
        batch: u64,
        git_ref: &str,
        verdict: &CiVerdict,
        held: Option<CiHeld>,
    ) {
        let Some(h) = held.filter(|_| matches!(verdict, CiVerdict::State(CiState::Pending))) else {
            polls.set(0);
            logged.set(false);
            self.d.landing.clear(self.pid, key);
            return;
        };
        polls.set(polls.get().saturating_add(1));
        if polls.get() < 2 {
            return;
        }
        let text = format!(
            "{}: batch {batch}: CI on {git_ref} finished ({}, run {}) but the verdict still waits: {}",
            self.project().id,
            h.conclusion,
            h.run,
            h.why
        );
        if !logged.replace(true) {
            tracing::warn!("{text}");
        }
        self.d.landing.raise(self.pid, key, "landing", &text);
        self.d.poke();
    }

    /// `direct-ci` and `local-only-ci`: push `mason/ci/<project>-b<batch>-<n>`, run CI
    /// on it, take the answer, delete the ref. `(green, notes, failed job names)`.
    ///
    /// A run that got no runner for `stuck_after_s` is cancelled and the same commit is pushed
    /// and triggered under the next `<n>`, once per batch (s1470, decision 1460). `timeout_s`
    /// counts from the first push.
    /// The CI record a reopened batch may carry on from for the commit `head` (#2616), or none
    /// when a new push and trigger are due: no record, a run not yet named (the trigger adopts
    /// it, under the recorded ref and floor), a run that cannot be read or was cancelled. A
    /// finished run is read again for its verdict by the wait itself.
    fn recorded_ci(
        &self,
        ci: &dyn mason_adapter_api::service::BuildSystemAdapter,
        rule: &mason_adapter_api::service::CiRule,
        batch: u64,
        head: &str,
    ) -> Option<mason_store::CiRecord> {
        let rec = self.d.store.batch_ci(batch, head).ok()??;
        if rec.run.is_empty() {
            return None;
        }
        match ci.verdict(&rec.run, &rec.ref_name, rec.floor, rule) {
            Ok(CiVerdict::State(CiState::Green | CiState::Pending)) => Some(rec),
            // Jobs that only never got a runner: the wait reruns them, or is still waiting
            // for a rerun it asked for (#3800).
            Ok(CiVerdict::State(CiState::Red { jobs, .. }))
                if all_never_got_a_runner(&jobs)
                    && ci
                        .red_attempts(&rec.run, &rec.ref_name, rec.floor)
                        .is_ok_and(|reds| {
                            rec.reruns < CI_JOB_RERUNS
                                || reds.iter().all(|r| asked_already(&rec.asked, r))
                        }) =>
            {
                Some(rec)
            }
            // A red whose every failed job is infrastructure proved nothing: run CI again.
            Ok(CiVerdict::State(CiState::Red { summary, jobs, .. }))
                if !cancelled_summary(&summary) && !all_infra(&jobs) =>
            {
                Some(rec)
            }
            _ => None,
        }
    }

    /// A finished run whose every failed job never got a runner (#3800): rerun those jobs
    /// alone, on the same run and ref, at most [`CI_JOB_RERUNS`] times per wait. `made` and
    /// `asked` are the wait's count and the attempts it asked to rerun, also kept with the
    /// batch's CI record. An attempt already asked for is the old result still being read.
    fn rerun_starved(
        &self,
        ci: &dyn mason_adapter_api::service::BuildSystemAdapter,
        (run, git_ref, floor): (&str, &str, u64),
        sha: &str,
        jobs: &[mason_adapter_api::service::JobFailure],
        (made, asked): (&mut u32, &mut String),
    ) -> Result<Starved, mason_adapter_api::service::ApiError> {
        use mason_adapter_api::service::ErrorKind;
        let reds = match ci.red_attempts(run, git_ref, floor) {
            Ok(reds) => reds,
            Err(e)
                if matches!(
                    e.kind,
                    ErrorKind::Unavailable | ErrorKind::RateLimited { .. }
                ) =>
            {
                return Err(e)
            }
            Err(_) => return Ok(Starved::Red),
        };
        if *made > 0 && (reds.is_empty() || reds.iter().any(|r| asked_already(asked, r))) {
            return Ok(Starved::Wait);
        }
        if reds.is_empty() || *made >= CI_JOB_RERUNS {
            return Ok(Starved::Red);
        }
        for (i, r) in reds.iter().enumerate() {
            if let Err(e) = ci.rerun_failed_jobs(&r.id) {
                self.say(&format!(
                    "CI on {git_ref}: the rerun of run {} was refused: {}",
                    r.id, e.detail
                ));
                if i > 0 {
                    self.cancel_ci(run, git_ref);
                }
                return Ok(Starved::Red);
            }
        }
        *made += 1;
        *asked = reds
            .iter()
            .map(|r| format!("{}:{}", r.id, r.attempt))
            .collect::<Vec<_>>()
            .join(",");
        let batch = self.batch_id.load(std::sync::atomic::Ordering::SeqCst);
        let _ = self.d.store.put_batch_ci_reruns(batch, sha, *made, asked);
        self.point("ci_rerun");
        let names: Vec<&str> = jobs.iter().map(|j| j.job.as_str()).collect();
        let which = if names.len() == 1 {
            "that job"
        } else {
            "those jobs"
        };
        let note = format!(
            "CI on {git_ref}: {} never got a runner; rerunning only {which} ({made} of {CI_JOB_RERUNS})",
            names.join(", ")
        );
        let _ = self.d.store.append_batch_note(batch, &note);
        self.say(&format!("batch #{batch}: {note}"));
        self.sub_notes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(note);
        Ok(Starved::Rerun)
    }

    fn ci_verify(&self, wt: &Path, head: &str) -> Result<(bool, Vec<String>, Vec<String>), String> {
        self.step(StepId::Ci);
        let (ci, cfg) = self.ci.clone().ok_or("the project has no [ci] section")?;
        self.ev.real_ci_red
            .store(false, std::sync::atomic::Ordering::SeqCst);
        let batch = self.batch_id.load(std::sync::atomic::Ordering::SeqCst);
        let next_name = || format!("mason/ci/{}-b{batch}-{}", self.project().id, self.next_n());
        let mut name = next_name();
        let focus = self
            .ci_focus
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        // What the configured workflow and required jobs must show, and the newest run already on
        // the ref (read before the push, so only this push's runs count).
        let rule = ci_rule(&cfg);
        // A batch reopened after a restart finds the run it waited on for this commit (#2616):
        // finished green or red it is the verdict, still going it is waited on under its own
        // floor. A missing, cancelled or other-commit run means a new push and trigger.
        let reopened = self.d.landing.lock().green_reuse.contains(&batch);
        let prior = if reopened && focus.is_none() {
            self.recorded_ci(ci.as_ref(), &rule, batch, head)
        } else {
            None
        };
        let mut reused_run: Option<String> = None;
        let mut known_run: Option<String> = None;
        let mut floor = match &prior {
            Some(rec) => {
                name.clone_from(&rec.ref_name);
                if !rec.run.is_empty() {
                    reused_run = Some(rec.run.clone());
                    known_run = Some(rec.run.clone());
                }
                rec.floor
            }
            None => self
                .ci_read(Instant::now(), cfg.timeout_s, cfg.poll_s, || {
                    ci.runs_floor(&name)
                })
                .map_err(|e| format!("CI: could not read the runs on {name}: {}", e.detail))?,
        };
        let unverified_key = self.alert_key("ci-unverified");
        let (sha, mut ref_id) = self.push_candidate(wt, head, "ci", &name)?;
        let _ = self.d.store.put_batch_ci(
            batch,
            &sha,
            &name,
            floor,
            known_run.as_deref().unwrap_or(""),
            now_ms(),
        );
        // A new wait starts its own count of reruns; a reused one carries it on.
        let (mut reruns, mut asked) = match &prior {
            Some(rec) => (rec.reruns, rec.asked.clone()),
            None => {
                let _ = self.d.store.put_batch_ci_reruns(batch, &sha, 0, "");
                (0, String::new())
            }
        };
        if let Some(run) = &reused_run {
            let note =
                format!("reusing CI run {run} of the same commit (reopened after a restart)");
            let _ = self.d.store.append_batch_note(batch, &note);
            self.say(&format!("batch #{batch}: {note}"));
            self.sub_notes
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(note);
        }
        // `timeout_s` and `stuck_after` count from here, and again from each rerun.
        let mut started = Instant::now();
        self.d.landing.ci.start(batch, &name, now_ms());
        match &focus {
            Some(f) => self.say(&format!(
                "waiting for CI on {name}: judged by {} alone",
                f.join(", ")
            )),
            None => self.say(&format!("waiting for CI on {name}")),
        }
        // The jobs of a focused run have their answer: the run is cancelled, not waited out.
        let answered = std::cell::Cell::new(false);
        let skipped = std::cell::Cell::new(false);
        let looks = std::cell::RefCell::new(Vec::<mason_core::ci_stuck::Look>::new());
        let stuck_key = self.alert_key("ci-stuck");
        // Polls in a row that found every run over and the verdict still Pending (#2611).
        let held_key = self.alert_key("ci-held");
        let held_polls = std::cell::Cell::new(0u32);
        let held_logged = std::cell::Cell::new(false);
        let finished_note = std::cell::Cell::new(false);
        // Why the last stall asked for a re-dispatch when it was no job at all (s1610).
        let no_jobs = std::cell::RefCell::new(None::<&str>);
        // The commit until the trigger names the run.
        let mut run_id = sha.clone();
        let r = loop {
            let run = match known_run.take() {
                Some(run) => run,
                None => match self.ask("CI trigger", started, cfg.timeout_s, cfg.poll_s, || {
                    ci.trigger(&name, &sha).map(Some)
                }) {
                    Ok(run) => run,
                    Err(e) => break Err(e),
                },
            };
            run_id.clone_from(&run);
            let _ = self
                .d
                .store
                .put_batch_ci(batch, &sha, &name, floor, &run, now_ms());
            // `Pending` as the answer: no job of the run got a runner, and the batch may
            // dispatch it again. The closure keeps the type of a plain verdict.
            let reran = std::cell::Cell::new(false);
            let waited = self.ask("CI", started, cfg.timeout_s, cfg.poll_s, || {
                // Land now: stop waiting. CI is owed on the base after the merge.
                if self.land_now() {
                    skipped.set(true);
                    return Ok(Some(CiState::Green));
                }
                let verdict = match &focus {
                    None => {
                        let (v, h) = ci.verdict_held(&run, &name, floor, &rule)?;
                        self.note_held(&held_key, &held_polls, &held_logged, batch, &name, &v, h);
                        Some(v)
                    }
                    Some(_) => None,
                };
                let (state, detail) = match &focus {
                    None => match verdict.expect("read above") {
                        CiVerdict::State(CiState::Pending) => {
                            // The jobs by state are for the display and the stall watch only.
                            let detail = ci.status_detail(&run).map(|d| d.1).unwrap_or_default();
                            (CiState::Pending, detail)
                        }
                        CiVerdict::State(done) => (done, vec![]),
                        CiVerdict::NotVerified(why) => {
                            let text = format!(
                                "{}: batch {batch}: CI on {name} could not be verified: {why}; no task is blamed and the batch waits",
                                self.project().id
                            );
                            self.d
                                .landing
                                .raise(self.pid, &unverified_key, "landing", &text);
                            self.d.poke();
                            not_verified_state(&why)
                        }
                    },
                    Some(f) => focus_state(ci.focus_verdict(&run, &name, f)?, f),
                };
                let state = match state {
                    CiState::Red {
                        failed,
                        summary,
                        jobs,
                    } if all_never_got_a_runner(&jobs) => {
                        match self.rerun_starved(
                            ci.as_ref(),
                            (&run, &name, floor),
                            &sha,
                            &jobs,
                            (&mut reruns, &mut asked),
                        )? {
                            Starved::Rerun => {
                                reran.set(true);
                                return Ok(Some(CiState::Pending));
                            }
                            Starved::Wait => CiState::Pending,
                            Starved::Red => CiState::Red {
                                failed,
                                summary,
                                jobs,
                            },
                        }
                    }
                    state => state,
                };
                if focus.is_some() && state != CiState::Pending {
                    answered.set(true);
                }
                Ok(match state {
                    CiState::Pending => {
                        self.ci_jobs(&name, &detail);
                        // For the landing view only; a failed read changes nothing.
                        let mut url = String::new();
                        if let Ok(p) = ci.progress(&run) {
                            self.d.landing.ci.update(batch, &p);
                            url = p
                                .workflows
                                .iter()
                                .map(|w| w.url.clone())
                                .find(|u| !u.is_empty())
                                .unwrap_or_default();
                        }
                        // No verdict changes here: it alerts, or asks for the re-dispatch.
                        let again = self.watch_stuck(
                            &mut looks.borrow_mut(),
                            &stuck_key,
                            started.elapsed().as_secs(),
                            cfg.stuck_after_s,
                            (&name, &run, &url),
                            &detail,
                            held_polls.get() > 0,
                        );
                        if again {
                            finished_note.set(held_polls.get() > 0);
                            let jobs: Vec<(u64, u64)> = detail
                                .iter()
                                .map(|w| (w.jobs.total, w.jobs.queued))
                                .collect();
                            *no_jobs.borrow_mut() = if held_polls.get() > 0 {
                                Some("the runs on it are finished but its verdict still waits")
                            } else if !mason_core::ci_stuck::never_started(&jobs) {
                                None
                            } else if detail.is_empty() {
                                Some("no workflow run exists for it, so GitHub dropped the trigger")
                            } else {
                                Some("the workflow run lists no job")
                            };
                        }
                        again.then_some(CiState::Pending)
                    }
                    done => Some(done),
                })
            });
            if reran.get() {
                // The same run, on the same ref: wait for its new attempt.
                known_run = Some(run);
                started = Instant::now();
                looks.borrow_mut().clear();
                held_polls.set(0);
                held_logged.set(false);
                self.d.landing.clear(self.pid, &held_key);
                continue;
            }
            if !matches!(waited, Ok(CiState::Pending)) {
                break waited;
            }
            // Cancel while the ref is there, then leave its runs out of the commit's state.
            let cancelled = self.cancel_ci(&run, &name);
            ci.disown(&run, &name);
            reused_run = None;
            let next = next_name();
            let read = self.ci_read(started, cfg.timeout_s, cfg.poll_s, || ci.runs_floor(&next));
            floor = match read {
                Ok(f) => f,
                // Only a refused read goes on without a floor.
                Err(e)
                    if crate::net::is_network(&e.detail)
                        || matches!(
                            e.kind,
                            mason_adapter_api::service::ErrorKind::RateLimited { .. }
                        ) =>
                {
                    break Err(format!(
                        "CI: could not read the runs on {next}: {}",
                        e.detail
                    ));
                }
                Err(_) => 0,
            };
            // A push that fails ends the batch; the old ref is left to the cleanup below.
            match self.push_candidate(wt, head, "ci", &next) {
                Ok((_, id)) => {
                    self.drop_candidate(&name, ref_id);
                    let note = match no_jobs.borrow_mut().take() {
                        Some(why) if finished_note.get() => format!(
                            "CI on {name} finished ({why}) and the verdict waited for {}: {}, re-dispatched once as {next}",
                            mason_core::ci_stuck::span(cfg.stuck_after_s),
                            runs_cancelled(cancelled)
                        ),
                        Some(why) => format!(
                            "CI on {name} showed no job for {} ({why}): {}, re-dispatched once as {next} for want of a job",
                            mason_core::ci_stuck::span(cfg.stuck_after_s),
                            runs_cancelled(cancelled)
                        ),
                        None => format!(
                            "CI on {name} got no runner for {}: {}, re-dispatched once as {next} for want of a runner",
                            mason_core::ci_stuck::span(cfg.stuck_after_s),
                            runs_cancelled(cancelled)
                        ),
                    };
                    let _ = self.d.store.append_batch_note(batch, &note);
                    self.say(&note);
                    *self.redispatched.lock().unwrap_or_else(|e| e.into_inner()) = Some(note);
                    name = next;
                    ref_id = id;
                    let _ = self
                        .d
                        .store
                        .put_batch_ci(batch, &sha, &name, floor, "", now_ms());
                }
                Err(e) => break Err(e),
            }
            looks.borrow_mut().clear();
            held_polls.set(0);
            held_logged.set(false);
            self.d.landing.clear(self.pid, &held_key);
            self.d.landing.ci.start(batch, &name, now_ms());
        };
        // The alert never outlives the run: finished, red, yielded, timed out or failed.
        self.d.landing.clear(self.pid, &stuck_key);
        self.d.landing.clear(self.pid, &held_key);
        self.d
            .landing
            .clear(self.pid, &self.alert_key("ci-stuck-outside"));
        match &r {
            Ok(CiState::Green) => {
                self.d.landing.clear(self.pid, &unverified_key);
                self.d.landing.ci.finish(batch, "green")
            }
            Ok(CiState::Red { .. }) => self.d.landing.ci.finish(batch, "red"),
            _ => {}
        }
        self.point("ci_finished");
        // No verdict (land now, timeout, an error): the run must not carry on by itself.
        let cancelled = if skipped.get() || r.is_err() || answered.get() {
            self.cancel_ci(&run_id, &name)
        } else {
            0
        };
        self.drop_candidate(&name, ref_id);
        // `ask` stops waiting once the stack is superseded; that is not the batch's failure.
        if r.is_err() && self.superseded().is_some() {
            self.d.landing.ci.finish(batch, "skipped");
            let note = cancelled_note(&name, "superseded", cancelled)
                .unwrap_or_else(|| format!("CI on {name}: not waited for (superseded)"));
            return Ok((true, vec![note], vec![]));
        }
        if skipped.get() {
            self.d.landing.ci.finish(batch, "skipped");
            self.stopped
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(crate::suites::ci_scope(self.project()));
            let cancelled = if cancelled > 0 {
                format!("; {}", runs_cancelled(cancelled))
            } else {
                String::new()
            };
            return Ok((
                true,
                vec![format!(
                    "CI on {name}: not waited for (land now){cancelled}; it runs on the base after the merge"
                )],
                vec![],
            ));
        }
        let r = r.map_err(|e| match cancelled_note(&name, "no verdict", cancelled) {
            Some(note) => format!("{e}; {note}"),
            None => e,
        });
        Ok(match r? {
            CiState::Green => {
                self.d.landing.clear(self.pid, "redbase");
                let reuse = reused_run
                    .as_ref()
                    .map(|r| format!(" (reusing CI run {r} of the same commit)"))
                    .unwrap_or_default();
                (true, vec![format!("CI on {name}: green{reuse}")], vec![])
            }
            CiState::Red {
                failed,
                summary,
                jobs,
            } => {
                let reuse = reused_run
                    .as_ref()
                    .map(|r| format!(" (reusing CI run {r} of the same commit)"))
                    .unwrap_or_default();
                let mut notes = vec![format!("CI on {name}: {summary}{reuse}")];
                // Nothing but infrastructure failed: the run says nothing about the change.
                if all_infra(&jobs) {
                    *self.ev.ci_infra.lock().unwrap_or_else(|e| e.into_inner()) = Some(
                        jobs.iter()
                            .map(|j| {
                                format!(
                                    "{}/{}: {}",
                                    j.workflow,
                                    j.job,
                                    j.infra.as_deref().unwrap_or_default()
                                )
                            })
                            .collect::<Vec<_>>()
                            .join("; "),
                    );
                    notes.push(format!(
                        "CI on {name}: infra only, not kept; the next batch runs it again"
                    ));
                }
                if judges(&cfg) {
                    notes.extend(self.judge_notes(&jobs));
                }
                let (more, excused) = self.red_notes(&jobs, true);
                notes.extend(more);
                if excused {
                    // Red on the base the same way: not the batch's, and the base's red does
                    // not stop landing. The notes say what was excused.
                    return Ok((true, notes, vec![]));
                }
                (false, notes, failed)
            }
            CiState::Pending => unreachable!("pending is waited out"),
        })
    }

    /// Remember pages on the host against every task of the batch, for the task detail.
    fn note_ci_links(&self, links: &[CiRef]) {
        for t in self.fps.keys() {
            record_ci_links(&self.d.task_dir(TaskId(*t)), links);
        }
    }

    /// One note per failed job the CI judged ("pr-gate/macOS: runner lost, rerun" or
    /// "pr-gate/Linux: real failure, not rerun"), and the flag that stops the red ladder's
    /// rerun when any of them is a real failure. Nothing is judged (no notes, no flag)
    /// when the CI gave no per-job reasons.
    fn judge_notes(&self, jobs: &[mason_adapter_api::service::JobFailure]) -> Vec<String> {
        let mut real = false;
        let notes = jobs
            .iter()
            .map(|j| match &j.infra {
                Some(why) => format!("{}/{}: {why}, rerun", j.workflow, j.job),
                None => {
                    real = true;
                    format!("{}/{}: real failure, not rerun", j.workflow, j.job)
                }
            })
            .collect();
        self.ev.real_ci_red
            .store(real, std::sync::atomic::Ordering::SeqCst);
        notes
    }

    /// What a red batch tells its tasks and the owner about the failed jobs (s174): the end
    /// of each job's log (about 60 lines in all), and the base branch's own state. A job
    /// whose failing tests all fail on the base too, with the same text, blames nobody and
    /// the batch waits ("red on <base> too"); with different text it waits and the owner
    /// is alerted; a test or job that is green on the base is still the batch's.
    /// `excuse`: a red that is the base's own (every failing test fails there with the same
    /// text) is excused, not held: the second value is true and the batch counts as green for
    /// those jobs. A pull-request run has already been abandoned, so it still waits.
    fn red_notes(
        &self,
        jobs: &[mason_adapter_api::service::JobFailure],
        excuse: bool,
    ) -> (Vec<String>, bool) {
        *self.ev.ci_red_pages.lock().unwrap_or_else(|e| e.into_inner()) = jobs
            .iter()
            .filter_map(|j| {
                let (run, job) = mason_adapters::github::run_and_job_of(j.url.as_deref()?)?;
                Some(crate::cifiles::RedJob {
                    label: format!("{}/{}", j.workflow, j.job),
                    run,
                    job,
                })
            })
            .collect();
        let mut notes = vec![];
        let logged: Vec<_> = jobs.iter().filter(|j| j.log.is_some()).collect();
        let each = (60 / logged.len().max(1)).max(10);
        for j in &logged {
            if let Some(l) = &j.log {
                notes.push(format!(
                    "--- {}/{}: end of the job's log ---\n{}",
                    j.workflow,
                    j.job,
                    mason_core::red_base::feedback_lines(l, each)
                ));
            }
        }
        let base = self.project().base.clone();
        let verdict = match crate::ci_watch::source(self.project(), "the landing CI comparison") {
            Ok((gh, _)) if !jobs.is_empty() => crate::ci_watch::assess(&gh, &base, jobs),
            _ => return (notes, false),
        };
        use mason_core::red_base::Verdict;
        match verdict {
            Verdict::Blame => self.d.landing.clear(self.pid, "redbase"),
            Verdict::RedOnBase(names) => {
                self.d.landing.clear(self.pid, "redbase");
                if excuse {
                    notes.push(format!(
                        "{names} red on {base} too (the same tests fail there): excused, not the batch's; landing goes on"
                    ));
                    return (notes, true);
                }
                let why = format!(
                    "{names} red on {base} too (the same tests fail there): nobody is blamed, the batch waits"
                );
                notes.push(why.clone());
                self.fail_service(why);
            }
            Verdict::Differs(texts) => {
                let why = format!(
                    "the same tests fail on {base} and in the batch, with different text: {texts}; nobody is blamed, the batch waits for the owner"
                );
                self.d.landing.raise(
                    self.pid,
                    "redbase",
                    "landing",
                    &format!("{}: {why}", self.project().id),
                );
                self.d.poke();
                notes.push(why.clone());
                self.fail_service(why);
            }
        }
        (notes, false)
    }

    /// The pull-request modes: push a branch, open a PR from it, wait for its checks.
    /// Red closes the PR; green keeps it (in `self.pr`) for the merge.
    fn pr_verify(&self, wt: &Path, head: &str) -> Result<(bool, Vec<String>, Vec<String>), String> {
        self.step(StepId::Ci);
        let host = self
            .host
            .clone()
            .ok_or("the project has no [host] section")?;
        self.ev.real_ci_red
            .store(false, std::sync::atomic::Ordering::SeqCst);
        let timeout = self
            .project()
            .services
            .ci
            .as_ref()
            .map_or(7200, |c| c.timeout_s);
        let poll = self.project().services.ci.as_ref().map_or(20, |c| c.poll_s);
        let batch = self.batch_id.load(std::sync::atomic::Ordering::SeqCst);
        let name = format!("mason/pr/{}-b{batch}-{}", self.project().id, self.next_n());
        let (_sha, ref_id) = self.push_candidate(wt, head, "pr", &name)?;
        let started = Instant::now();
        let ids = self
            .fps
            .keys()
            .map(|k| format!("#{k}"))
            .collect::<Vec<_>>()
            .join(" ");
        let opened = self.ask("opening the pull request", started, timeout, poll, || {
            host.open_pr(
                &self.project().base,
                &name,
                &format!("MASON batch {batch}: tasks {ids}"),
                &format!("Landed by MASON (batch {batch}): {ids}."),
            )
            .map(Some)
        });
        let pr = match opened {
            Ok(pr) => pr,
            Err(e) => {
                let n = self.cancel_ci("", &name);
                self.drop_candidate(&name, ref_id);
                return Err(match cancelled_note(&name, "no verdict", n) {
                    Some(note) => format!("{e}; {note}"),
                    None => e,
                });
            }
        };
        let _ = self.d.store.set_ref_number(ref_id, pr.number);
        self.point("pr_opened");
        self.note_ci_links(&[CiRef {
            label: format!("PR #{}", pr.number),
            url: pr.url.clone(),
            kind: "pull_request",
        }]);
        // A newer green PR replaces an older one the batch was holding.
        let mut replaced = None;
        let old = self.pr.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(old) = old {
            let n = self.abandon_pr(old.number, &old.branch, old.ref_id);
            replaced = cancelled_note(&old.branch, "a newer pull request", n);
        }
        self.say(&format!(
            "waiting for the pull request's checks (#{})",
            pr.number
        ));
        let st = self.ask("the pull request's checks", started, timeout, poll, || {
            let st = host.pr_status(pr.number)?;
            if let Some(c) = &st.counts {
                self.checks(c);
            }
            Ok(match (st.state, st.checks) {
                (PrState::Closed, _) => Some(st),
                (_, Checks::Pending) => None,
                _ => Some(st),
            })
        });
        let st = match st {
            Ok(st) => st,
            Err(e) => {
                let n = self.abandon_pr(pr.number, &name, ref_id);
                let notes = replaced
                    .into_iter()
                    .chain(cancelled_note(&name, "no verdict", n));
                return Err(notes.fold(e, |e, note| format!("{e}; {note}")));
            }
        };
        self.point("pr_checked");
        self.note_ci_links(
            &st.jobs
                .iter()
                .filter_map(|j| {
                    Some(CiRef {
                        label: j.job.clone(),
                        url: j.url.clone()?,
                        kind: "check",
                    })
                })
                .collect::<Vec<_>>(),
        );
        if st.checks == Checks::Red || st.state == PrState::Closed {
            let cancelled = self.abandon_pr(pr.number, &name, ref_id);
            let why = if st.state == PrState::Closed && st.checks != Checks::Red {
                "the PR was closed"
            } else {
                "checks failed"
            };
            let mut notes = vec![format!(
                "PR #{} ({name}): {why}: {}",
                pr.number,
                st.failed.join(", ")
            )];
            if self.project().services.ci.as_ref().is_some_and(judges) {
                notes.extend(self.judge_notes(&st.jobs));
            }
            notes.extend(self.red_notes(&st.jobs, false).0);
            notes.extend(replaced);
            if cancelled > 0 {
                notes.push(format!("CI on {name}: {}", runs_cancelled(cancelled)));
            }
            return Ok((false, notes, st.failed));
        }
        *self.pr.lock().unwrap_or_else(|e| e.into_inner()) = Some(OpenPr {
            number: pr.number,
            branch: name.clone(),
            ref_id,
        });
        let mut notes = vec![format!("PR #{}: checks green", pr.number)];
        notes.extend(replaced);
        Ok((true, notes, vec![]))
    }

    /// Merge the verified PR (or hand it to the host's queue), waiting for any
    /// review it needs. If the base moved so the host refuses, fold the new tip
    /// in and push (a plain push: the PR's own branch only grows), and the
    /// checks run again.
    fn finish_pr(&self, batch: &Batch, int_wt: &Path) -> Result<PrEnd, String> {
        let host = self
            .host
            .clone()
            .ok_or("the project has no [host] section")?;
        let open = self
            .pr
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .ok_or("no pull request is open for the batch")?;
        let timeout = self
            .project()
            .services
            .ci
            .as_ref()
            .map_or(7200, |c| c.timeout_s);
        let poll = self.project().services.ci.as_ref().map_or(20, |c| c.poll_s);
        let started = Instant::now();
        let base_ref = batch.base_ref();
        let waiting = self.alert_key("review");
        let queue = self.cfg.mode == config::Mode::HostQueue;
        let mut queued = false;
        let mut folds = 0;
        let mut last_head = git::rev_parse(int_wt, "HEAD").map_err(|e| e.to_string())?;
        self.point("batch_before_promote");
        loop {
            let st = self.ask("the pull request", started, timeout, poll, || {
                host.pr_status(open.number).map(Some)
            })?;
            match st.state {
                PrState::Merged => {
                    *self.merged_ref.lock().unwrap_or_else(|e| e.into_inner()) = Some(open.ref_id);
                    self.d.landing.clear(self.pid, &waiting);
                    let remote = self.remote()?;
                    let _ = self
                        .retried(|| git::run(&self.project().path, &["fetch", "--prune", &remote]));
                    let commit = git::rev_parse(&self.project().path, &base_ref)
                        .map_err(|e| e.to_string())?;
                    self.point("batch_after_promote");
                    return Ok(PrEnd::Merged(commit));
                }
                PrState::Closed => {
                    self.d.landing.clear(self.pid, &waiting);
                    return Ok(PrEnd::Closed(if queue {
                        "dropped from the host's merge queue".into()
                    } else {
                        "closed without merging".into()
                    }));
                }
                PrState::Open => {}
            }
            if st.checks == Checks::Red {
                self.d.landing.clear(self.pid, &waiting);
                return Ok(PrEnd::Red);
            }
            if st.review == Review::ChangesRequested {
                self.d.landing.clear(self.pid, &waiting);
                return Ok(PrEnd::ChangesRequested);
            }
            if st.checks == Checks::Pending {
                self.note(
                    StepId::Promoting,
                    "waiting for the pull request's checks",
                    None,
                );
                self.nap(poll);
                continue;
            }
            if st.review == Review::Required {
                self.note(StepId::Promoting, "waiting for review", None);
                self.d.landing.raise(
                    self.pid,
                    &waiting,
                    "needs_you",
                    &format!(
                        "{}: pull request #{} is waiting for an approval",
                        self.project().id,
                        open.number
                    ),
                );
                self.d.poke();
                self.nap(poll);
                continue;
            }
            self.d.landing.clear(self.pid, &waiting);
            if queue {
                self.note(StepId::Promoting, "in the host's merge queue", None);
                if !queued {
                    self.ask("the merge queue", started, timeout, poll, || {
                        host.enqueue(open.number).map(Some)
                    })?;
                    queued = true;
                }
                self.nap(poll);
                continue;
            }
            // Only the verified commit may merge: the PR's head must still be ours, and the base
            // tip must already be in it (otherwise the host's own merge commit, base + PR, would
            // land without ever being tested).
            if st.head != last_head {
                return Ok(PrEnd::Closed("the pull request's head moved".into()));
            }
            let remote = self.remote()?;
            let _ = self.retried(|| git::run(&self.project().path, &["fetch", "--prune", &remote]));
            let tip = git::rev_parse(&self.project().path, &base_ref).map_err(|e| e.to_string())?;
            if !git::is_ancestor(int_wt, &tip, &last_head) {
                if let Some(end) =
                    self.fold_pr(int_wt, &base_ref, &open.branch, &mut last_head, &mut folds)?
                {
                    return Ok(end);
                }
                self.nap(poll);
                continue;
            }
            self.note(StepId::Promoting, "merging the pull request", None);
            match host.merge_pr(open.number, &last_head) {
                Ok(()) => continue, // read Merged on the next look
                Err(e) if e.permanent() => {
                    // Refused. Did the base move under us? Then fold it in and let checks run again.
                    let _ = self
                        .retried(|| git::run(&self.project().path, &["fetch", "--prune", &remote]));
                    let tip = git::rev_parse(&self.project().path, &base_ref)
                        .map_err(|e| e.to_string())?;
                    if git::is_ancestor(int_wt, &tip, &last_head) {
                        return Err(format!(
                            "the host refused to merge pull request #{}: {}",
                            open.number, e.detail
                        ));
                    }
                    if let Some(end) =
                        self.fold_pr(int_wt, &base_ref, &open.branch, &mut last_head, &mut folds)?
                    {
                        return Ok(end);
                    }
                    self.nap(poll);
                }
                Err(e) => {
                    // Transient: look again.
                    self.d.landing.raise(
                        self.pid,
                        &self.alert_key("service"),
                        "landing",
                        &format!("{}: merging: {}", self.project().id, e.detail),
                    );
                    self.nap(poll);
                }
            }
        }
    }

    /// Fold the base's new tip into the PR's branch and push it (a plain push: the PR's own
    /// branch only grows); the checks then run again. `Some` ends the batch.
    fn fold_pr(
        &self,
        int_wt: &Path,
        base_ref: &str,
        branch: &str,
        last_head: &mut String,
        folds: &mut u32,
    ) -> Result<Option<PrEnd>, String> {
        let remote = self.remote()?;
        *folds += 1;
        if *folds > self.cfg.max_fold {
            return Ok(Some(PrEnd::BaseKeptMoving));
        }
        if let git::CatchUp::Conflict(_) =
            git::catch_up_with(int_wt, base_ref, &self.cfg.json_union, &self.cfg.resolve)
                .map_err(|e| e.to_string())?
        {
            return Ok(Some(PrEnd::Conflict));
        }
        let head = git::rev_parse(int_wt, "HEAD").map_err(|e| e.to_string())?;
        if head != *last_head {
            self.over_network(|| {
                git::run(
                    int_wt,
                    &[
                        "push",
                        "--porcelain",
                        &remote,
                        &format!("{head}:refs/heads/{branch}"),
                    ],
                )
            })
            .map_err(|e| format!("could not update {branch}: {e}"))?;
            *last_head = head;
        }
        Ok(None)
    }

    /// Take down whatever the batch put on the outside: close its PR, delete its refs.
    fn clean_outside(&self) {
        let batch = self.batch_id.load(std::sync::atomic::Ordering::SeqCst);
        let merged = *self.merged_ref.lock().unwrap_or_else(|e| e.into_inner());
        remove_refs(&self.d, self.pid, Some(batch), merged, self.backoff());
        self.d.landing.clear(self.pid, &self.alert_key("review"));
        self.d.landing.clear(self.pid, &self.alert_key("service"));
    }

    fn park(
        &self,
        parked: &mut Vec<Parked>,
        active: &mut Vec<BatchTask>,
        blamed: &[u64],
        batch_id: u64,
        vr: &crate::suites::OverRun,
    ) {
        if let [task] = active.as_slice() {
            if blamed.contains(&task.id) {
                red_tests::park_alone(&self.d.store, batch_id, &vr.failing, task.id);
            }
        }
        let jobs = self.ci_jobs_of(vr);
        for id in blamed {
            self.leave_jobs(*id, &jobs);
            crate::batch_jobs::record_landing_red(&self.d, TaskId(*id), &vr.failed, &vr.failing);
            // What the pre-check predicted for it, if anything: the build now confirmed it.
            let predicted = self
                .d
                .landing
                .lock()
                .semantic_pending
                .get(&TaskId(*id))
                .cloned()
                .unwrap_or_default();
            let mut reason = format!(
                "red in batch #{batch_id}: {}{}",
                vr.failed.iter().cloned().collect::<Vec<_>>().join(", "),
                self.lint_reason_places(vr)
            );
            let mut feedback = self.with_ci_logs(
                *id,
                format!(
                    "Your change made {} red when it landed with the others (batch #{batch_id}).\n{}",
                    vr.failed.iter().cloned().collect::<Vec<_>>().join(", "),
                    vr.notes.join("\n")
                ),
            );
            if let Some(first) = predicted.first() {
                reason.push_str(&format!("; breaks code on the base: {first}"));
                feedback.push_str(&format!(
                    "\n\nThe landing pre-check had predicted this change breaks code on the base, and the build is red:\n- {}",
                    predicted.join("\n- ")
                ));
            }
            parked.push(Parked {
                task: *id,
                reason,
                feedback,
                conflict: false,
            });
        }
        active.retain(|t| !blamed.contains(&t.id));
    }

    /// The member that is the fix task of the freeze this project holds, if one is in `active`.
    fn freeze_fix_in(&self, active: &[BatchTask]) -> Option<u64> {
        let id = &self.project().id;
        let fix = self
            .d
            .store
            .freezes()
            .ok()?
            .into_iter()
            .find(|f| f.project == *id)?
            .fix_task?;
        active.iter().any(|t| t.id == fix).then_some(fix)
    }

    /// Send the base-fix task `fix` back: its change left the red checks red. The feedback holds
    /// the tails of the red logs of this batch, saved in the task's folder too (#2920).
    fn park_failed_fix(
        &self,
        parked: &mut Vec<Parked>,
        active: &mut Vec<BatchTask>,
        fix: u64,
        batch_id: u64,
        vr: &crate::suites::OverRun,
        log_dir: &Path,
    ) {
        self.park(parked, active, &[fix], batch_id, vr);
        let tails = crate::diagnose::batch_red_tails(
            log_dir,
            &self.d.task_dir(TaskId(fix)),
            batch_id,
            6,
            40,
        );
        if let Some(p) = parked.iter_mut().rev().find(|p| p.task == fix) {
            p.reason = format!("the fix did not fix the base: {}", p.reason);
            p.feedback = format!(
                "The base is red, and your change is the fix for it, but the failing checks are still red with your change (batch #{batch_id}). It did not fix the base.\n{}\n\n{tails}",
                p.feedback
            );
        }
    }

    /// The CI jobs `vr`'s red is made of, when it is the CI's red alone (not a suite's, which a
    /// task's own test step runs); none otherwise.
    fn ci_jobs_of(&self, vr: &crate::suites::OverRun) -> Vec<String> {
        let jobs = self.ev.ci_red_jobs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let same = !jobs.is_empty()
            && vr.failed.len() == jobs.iter().collect::<BTreeSet<_>>().len()
            && jobs.iter().all(|j| vr.failed.contains(j));
        if same {
            jobs
        } else {
            vec![]
        }
    }

    /// Leave the CI jobs a task was sent back for, for its next test step (decision 1329);
    /// with none, forget the ones an earlier send-back left.
    fn leave_jobs(&self, task: u64, jobs: &[String]) {
        crate::batch_jobs::record(&self.d.task_dir(TaskId(task)), jobs);
    }

    /// `feedback` for a task sent back, with the failed CI jobs' whole logs saved into its
    /// folder and named, when the batch's red was CI's (task 1466).
    fn with_ci_logs(&self, task: u64, feedback: String) -> String {
        let jobs = self.ev.ci_red_pages
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let dir = self.d.task_dir(TaskId(task));
        let note = crate::cifiles::save_red(self.project(), &dir, &jobs);
        if note.is_empty() {
            feedback
        } else {
            format!("{feedback}\n\n{note}")
        }
    }

    /// Preserve the evidence used by the existing fallback ladder while checking another tree.
    fn with_red_evidence<T>(&self, run: impl FnOnce() -> T) -> T {
        macro_rules! preserve {
            ($($field:ident),+ $(,)?) => {{
                $(let $field = self.ev.$field.lock().unwrap_or_else(|e| e.into_inner()).clone();)+
                let floor = self.ev.floor_red.load(std::sync::atomic::Ordering::SeqCst);
                let real_ci = self.ev.real_ci_red.load(std::sync::atomic::Ordering::SeqCst);
                let result = run();
                $( *self.ev.$field.lock().unwrap_or_else(|e| e.into_inner()) = $field; )+
                self.ev.floor_red.store(floor, std::sync::atomic::Ordering::SeqCst);
                self.ev.real_ci_red.store(real_ci, std::sync::atomic::Ordering::SeqCst);
                result
            }};
        }
        preserve!(ci_red_jobs, ci_red_pages, ci_infra, lint_files, lint_where)
    }

    /// True once the fix leg of a race has its repair verified green: the search stops at its
    /// next probe boundary (runs in flight finish into the cache).
    fn race_fix_won(&self) -> bool {
        self.race
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .is_some_and(|c| c.fix_head().is_some())
    }

    /// A Runner for a race leg: the same batch and project, evidence of its own, so its
    /// verifications cannot overwrite what the search reads (decision 3274).
    fn leg_runner(&self) -> Result<Runner, String> {
        let p = self.project();
        let ci = crate::services::ci(p)?;
        let host = crate::services::host(p)?;
        let mut leg = Runner::new(
            self.d.clone(),
            self.pid,
            self.slot,
            self.waits.clone(),
            self.cfg.clone(),
            self.kind.clone(),
            self.link.clone(),
            ci,
            host,
        );
        leg.dropped = self.dropped.clone();
        leg.stopped = self.stopped.clone();
        leg.own_green = self.own_green.clone();
        leg.batch_id.store(
            self.batch_id.load(std::sync::atomic::Ordering::SeqCst),
            std::sync::atomic::Ordering::SeqCst,
        );
        // Host ids name one run: the leg's are in a range of their own.
        leg.runs.store(1 << 32, std::sync::atomic::Ordering::SeqCst);
        leg.fast_tier.store(
            self.fast_tier.load(std::sync::atomic::Ordering::SeqCst),
            std::sync::atomic::Ordering::SeqCst,
        );
        Ok(leg)
    }

    /// Start the fix leg of a race on its own thread and worktree.
    fn race_start(&self, inputs: RaceInputs) -> Result<RaceLeg, String> {
        let leg = self.leg_runner()?;
        let cell = Arc::new(RaceCell::new());
        *self.race.lock().unwrap_or_else(|e| e.into_inner()) = Some(cell.clone());
        let c = cell.clone();
        std::thread::Builder::new()
            .name(format!("fix-race-b{}", inputs.batch_id))
            .spawn(move || {
                let d = leg.d.clone();
                crate::bg::guarded(&d, "the fix leg of a race", || c.finish(), || {
                    leg.race_leg(&inputs, &c);
                    c.finish();
                });
            })
            .map_err(|e| e.to_string())?;
        Ok(RaceLeg {
            cell,
            began: Instant::now(),
        })
    }

    /// The leg: its worktree, the base reading, then repair attempts until one verifies green,
    /// the budgets are spent, or the search settles first.
    fn race_leg(&self, inp: &RaceInputs, cell: &RaceCell) {
        use crate::fixagent::{begin, finish, record, restore, Failure};
        let d = &self.d;
        let lock = d.repo_lock(self.pid);
        let mut name = inp.int_wt.as_os_str().to_owned();
        // A later round's leg has a name of its own: the last round's may still be ending.
        let tag = if inp.round <= 1 {
            "-fix".to_string()
        } else {
            format!("-fix{}", inp.round)
        };
        name.push(&tag);
        let wt = PathBuf::from(name);
        let branch = format!("{}{tag}", inp.int_branch);
        {
            let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
            let repo = &self.project().path;
            let _ = git::run(repo, &["worktree", "prune"]);
            let made = if wt.join(".git").exists() {
                git::run(&wt, &["checkout", "--force", "-B", &branch, &inp.asm.head])
                    .and_then(|_| git::run(&wt, &["clean", "-fd", "--quiet"]))
            } else {
                git::run(
                    repo,
                    &[
                        "worktree",
                        "add",
                        "--force",
                        "-B",
                        &branch,
                        &wt.display().to_string(),
                        &inp.asm.head,
                    ],
                )
            };
            if let Err(e) = made {
                cell.note(format!("fix race: no worktree for the fixer ({e}): the search runs alone"));
                return;
            }
        }
        let _cleanup = ExtraWorktrees {
            repo: &self.project().path,
            lock: &lock,
            items: vec![(wt.clone(), branch.clone())],
        };
        if let Err(e) = crate::jobs::setup_checkout(&inp.def, &wt) {
            tracing::warn!(batch = inp.batch_id, "{e}");
        }
        if !inp.floor {
            match self.fix_base_reading(
                &inp.def,
                &inp.red,
                &wt,
                &branch,
                &inp.asm,
                &inp.log_dir,
                inp.batch_id,
                inp.round,
            ) {
                Ok(Some(true)) => {
                    cell.note(
                        "fix race: the failing checks are red on the base too: no repair tried, the search decides",
                    );
                    return;
                }
                Ok(_) => {}
                Err(e) => {
                    cell.note(format!("fix race: the base reading failed ({e}): no repair tried"));
                    return;
                }
            }
            let _ = self.take_service_error();
        }
        let mut red = red_copy(&inp.red);
        let mut signature = inp.signature.clone();
        let mut fails = inp.failed_before.clone();
        let done = inp.fix_attempts;
        loop {
            if cell.stopped() || d.is_shutting_down() || self.yield_now() {
                return;
            }
            if done >= self.cfg.fix_attempts || fails.len() >= self.cfg.fix_failures {
                return;
            }
            if fails.iter().any(|(_, s)| *s == signature) {
                cell.note("fix race: an attempt already failed on this red");
                return;
            }
            let number = done + fails.len() + 1;
            let prefix = format!("b{}-r{}-race{number}", inp.batch_id, inp.round);
            if let Err(e) = begin(&inp.log_dir, &signature) {
                cell.note(format!("fix race: could not reserve an attempt: {e}"));
                return;
            }
            let mut newest = None;
            let outcome = self.race_round(inp, &red, &wt, &branch, &prefix, &signature, cell, &mut newest);
            let search_ms = cell.began.elapsed().as_millis() as u64;
            let probes = cell.probes.load(std::sync::atomic::Ordering::SeqCst);
            let (label, detail) = match &outcome {
                Ok(head) => ("fixed", head.clone()),
                Err(f) => {
                    let (l, w) = f.result();
                    (l, w.to_string())
                }
            };
            let won = match &outcome {
                Ok(head) => cell.fix_wins(head),
                Err(_) => false,
            };
            // A repair the search outran, or that the gate would not let through for the owner's
            // want, is kept as a patch for the owner and named as unverified.
            let keep_patch = match &outcome {
                Ok(_) => !won,
                Err(Failure::Refused(why)) => why.contains("needs the owner"),
                Err(Failure::Stopped(_)) => cell.search_won(),
                _ => false,
            };
            if keep_patch {
                if let Ok(diff) = git::run(&wt, &["diff", "--no-ext-diff", &inp.asm.head, "HEAD"]) {
                    if !diff.trim().is_empty() {
                        let path = inp.log_dir.join(format!("fix-race-{number}.patch"));
                        if std::fs::write(&path, diff).is_ok() {
                            cell.note(format!(
                                "an unverified fixer patch is saved as {}",
                                path.display()
                            ));
                        }
                    }
                }
            }
            let stopped = matches!(&outcome, Err(Failure::Stopped(_))) || (outcome.is_ok() && !won);
            finish(
                &inp.log_dir,
                &signature,
                (outcome.is_err() && !stopped).then_some(label),
            );
            record(
                d,
                crate::fixagent::Record {
                    at_ms: now_ms(),
                    batch: inp.batch_id,
                    project: &self.project().id,
                    round: inp.round,
                    attempt: number,
                    outcome: if outcome.is_ok() && !won { "stopped" } else { label },
                    detail: &detail,
                    mode: "race",
                    won,
                    search_ms,
                    probes,
                },
            );
            let one_line: String = detail
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .chars()
                .take(1000)
                .collect();
            if won {
                let marker = inp.log_dir.join(format!("fix-attempt-{}", done + 1));
                let _ = std::fs::write(marker, &signature);
                cell.note(format!("fix-forward fixed in a race with the search ({one_line})"));
                return;
            }
            if stopped {
                cell.note(format!("fix race attempt {number} stopped ({one_line}); not counted"));
                return;
            }
            if let Err(Failure::Unrepaired(text)) = &outcome {
                if let Some(pair) = decision_pair(text) {
                    *cell.pair.lock().unwrap_or_else(|e| e.into_inner()) = Some(pair);
                    cell.note(format!(
                        "fix race: the fixer needs a decision between #{} and #{} (an interaction red); recorded here, the search is not told",
                        pair.0, pair.1
                    ));
                }
            }
            cell.note(format!(
                "fix race attempt {number} {label} ({one_line}) [counted against fix_failures, {} of {}]",
                fails.len() + 1,
                self.cfg.fix_failures
            ));
            fails.push((label.to_string(), signature.clone()));
            if restore(&wt, &branch, &inp.asm.head).is_err() {
                return;
            }
            // The next attempt is on the newest red: the original and what the last one added.
            if let Some(n) = newest.take() {
                let n: crate::suites::OverRun = n;
                red.failed.extend(n.failed.iter().cloned());
                for (suite, tests) in &n.failing {
                    let e = red.failing.entry(suite.clone()).or_default();
                    for t in tests {
                        if !e.contains(t) {
                            e.push(t.clone());
                        }
                    }
                }
                red.notes = n.notes.clone();
                signature = crate::fixagent::signature_with(&red.failed, &red.failing, "");
            }
        }
    }

    /// One repair attempt of a race leg, in the leg's worktree. As [`Runner::fix_round`], with
    /// the race gate: every repair is reviewed, a protected path is refused, the daemon adds
    /// the trailers, and a failure the red did not have is rerun once before it counts.
    #[allow(clippy::too_many_arguments)]
    fn race_round(
        &self,
        inp: &RaceInputs,
        red: &crate::suites::OverRun,
        wt: &Path,
        branch: &str,
        prefix: &str,
        signature: &str,
        cell: &RaceCell,
        newest: &mut Option<crate::suites::OverRun>,
    ) -> Result<String, crate::fixagent::Failure> {
        use crate::fixagent::{gate_race, remaining, restore, session, Failure};
        let asm = &inp.asm;
        let batch_id = inp.batch_id;
        let def = &inp.def;
        let member_heads: Vec<&str> = inp.active.iter().map(|t| t.head.as_str()).collect();
        let stop = || -> Option<String> {
            if cell.stopped() {
                return Some("the search settled first".to_string());
            }
            self.link
                .abandoned()
                .map(|why| format!("abandoned by the owner: {why}"))
                .or_else(|| {
                    (self.forced() || self.land_now())
                        .then(|| "stopped by the owner (Force or Land now on a member)".to_string())
                })
        };
        let began = Instant::now();
        let timeout = self.cfg.fix_timeout;
        restore(wt, branch, &asm.head).map_err(Failure::Refused)?;
        let failed: Vec<String> = red.failed.iter().cloned().collect();
        let diff = git::run(
            wt,
            &["diff", "--no-ext-diff", "--no-textconv", &asm.base_tip, &asm.head],
        )
        .map_err(|e| Failure::Unrepaired(e.to_string()))?;
        let world = self.d.world().map_err(|e| Failure::Unrepaired(e.to_string()))?;
        let tasks = inp
            .active
            .iter()
            .filter_map(|t| world.tasks.get(&TaskId(t.id)))
            .map(|t| format!("#{} {}\n{}", t.id.0, t.title, t.body))
            .collect::<Vec<_>>()
            .join("\n\n");
        let failing = red
            .failing
            .iter()
            .map(|(s, tests)| format!("{s}: {}", tests.join(", ")))
            .collect::<Vec<_>>()
            .join("\n");
        let notes = mason_landing::judge::tail(&red.notes.join("\n"), 80);
        let context = format!(
            "This repair runs beside the search for the culprit; protected files are off limits to it (a repair that touches one is refused).\nBase: {}\nFailing suites: {}\n{failing}\nCI:{}\nLint places:{}\n\n{notes}\n\nTask descriptions\n{tasks}\n\nCombined diff\n{diff}",
            asm.base_tip,
            failed.join(", "),
            inp.links,
            inp.lint,
        );
        // One LLM slot for the session, waited for at most `fix_race_slot_wait`.
        *self.slot_deadline.lock().unwrap_or_else(|e| e.into_inner()) =
            Some(Instant::now() + self.cfg.fix_race_slot_wait);
        let lease = self.hold(
            def,
            crate::sched::needs_of(&Default::default(), Some(&self.project().account)),
            true,
        );
        *self.slot_deadline.lock().unwrap_or_else(|e| e.into_inner()) = None;
        let lease = match lease {
            Ok(l) => l,
            Err(_) => {
                cell.note("no LLM slot free: the search runs alone");
                cell.stop();
                return Err(Failure::Stopped("no LLM slot free".into()));
            }
        };
        let session_result = session(
            &self.d,
            self.project(),
            wt,
            batch_id,
            &context,
            &[],
            remaining(began, timeout)?,
            Some(&stop),
        );
        drop(lease);
        session_result?;
        remaining(began, timeout)?;
        // The trailers go in before the gate pins the commit.
        let message = git::run(wt, &["log", "-1", "--format=%B"])
            .map_err(|e| Failure::Refused(e.to_string()))?;
        let ids: Vec<u64> = inp.active.iter().map(|t| t.id).collect();
        let amended = with_trailers(&message, &race_trailers(batch_id, &ids, signature));
        git::run(wt, &["commit", "--amend", "--quiet", "-m", &amended])
            .map_err(|e| Failure::Refused(e.to_string()))?;
        let review = |found: &crate::protect::Inspection,
                      change: &crate::selfguard::Change,
                      head: &str|
         -> Result<(), String> {
            let tasks: Vec<crate::trustreview::TaskText> = inp
                .active
                .iter()
                .filter_map(|t| crate::trustreview::Subject::task_text(&self.d, t.id))
                .collect();
            let context = format!(
                "This is a repair made by a fix-forward agent racing the search for landing batch #{batch_id}, not a task's own change. The checks of the batch were red: {}.\n{}",
                failed.join(", "),
                mason_landing::judge::tail(&red.notes.join("\n"), 40),
            );
            let subject = crate::trustreview::Subject::landing(
                &self.d,
                self.project(),
                wt,
                format!("batch #{batch_id}'s fix-forward repair (race)"),
                crate::trustreview::Subject::repair_key(batch_id),
                u64::MAX - batch_id,
                tasks,
                context,
            );
            let model = self
                .project()
                .self_cfg
                .as_ref()
                .and_then(|c| c.review_model.as_deref());
            match crate::trustreview::judge(&subject, found, &change.files, &change.diff, head, model) {
                crate::trustreview::Judged::Approved(_) => Ok(()),
                crate::trustreview::Judged::Refused(text)
                | crate::trustreview::Judged::Unavailable(text) => {
                    Err(format!("the reviewer set the repair aside: {text}"))
                }
            }
        };
        let check = || -> Result<String, Failure> {
            let head = gate_race(
                self.project(),
                wt,
                branch,
                &asm.base_tip,
                &member_heads,
                &asm.head,
                self.cfg.fix_max_lines,
                &review,
            )?;
            if let Some((path, why)) =
                append_only_violation(wt, &self.cfg.append_only, &asm.base_tip, &head)
                    .map_err(|e| Failure::Refused(e.to_string()))?
            {
                return Err(Failure::Refused(format!("append-only path {path}: {why}")));
            }
            Ok(head)
        };
        let head = check()?;
        if let Some(why) = stop() {
            return Err(Failure::Stopped(why));
        }
        self.say(&format!("batch #{batch_id}: verifying race fix-forward commit {head}"));
        let mut result = self.verify(def, &inp.suites, wt, &asm.base_tip, &inp.log_dir, prefix);
        if !result.green && newly_red(&result, red) && stop().is_none() {
            let _ = self.take_service_error();
            result = self.verify(
                def,
                &inp.suites,
                wt,
                &asm.base_tip,
                &inp.log_dir,
                &format!("{prefix}-rerun"),
            );
        }
        if let Some(e) = self.take_service_error() {
            return Err(Failure::Stopped(format!("the verification service failed: {e}")));
        }
        if let Some(why) = stop() {
            return Err(Failure::Stopped(why));
        }
        if self.forced() || self.land_now() {
            return Err(Failure::Stopped("stopped by the owner".into()));
        }
        if !result.green {
            let detail = still_red_detail(&result.failed, &result.failing, &result.notes);
            *newest = Some(red_copy(&result));
            return Err(Failure::Unrepaired(detail));
        }
        // The gate (and its review) ran once; verification must not have changed the commit.
        let verified = git::rev_parse(wt, "HEAD").map_err(|e| Failure::Refused(e.to_string()))?;
        let clean = git::run(wt, &["status", "--porcelain"])
            .map_err(|e| Failure::Refused(e.to_string()))?;
        if verified != head || !clean.is_empty() {
            return Err(Failure::Refused("verification changed the fix commit".into()));
        }
        Ok(head)
    }

    #[allow(clippy::too_many_arguments)]
    fn fix_base_reading(
        &self,
        def: &mason_definition::Definition,
        red: &crate::suites::OverRun,
        wt: &Path,
        branch: &str,
        asm: &Assembled,
        log_dir: &Path,
        batch_id: u64,
        round: usize,
    ) -> Result<Option<bool>, String> {
        let read = |args: &[&str]| git::run(wt, args).map_err(|e| e.to_string());
        // Do not cover up a verification command that changed the tree it tested.
        if read(&["rev-parse", "HEAD"])?.trim() != asm.head
            || !read(&["status", "--porcelain"])?.is_empty()
        {
            return Ok(None);
        }
        let failed: Vec<String> = red.failed.iter().cloned().collect();
        // A run that proved nothing says nothing about the base (#2920).
        if red_is_vacuous(&RedShape::of(red)) {
            return Ok(None);
        }
        let prefix = format!("b{batch_id}-r{round}-fix-base");
        let mapped = self.local_suites(def, &red.failed);
        let ci_jobs = self.ci_jobs_of(red);
        if self.cfg.mode.uses_pr() && !ci_jobs.is_empty() {
            // A PR with the base as its head would be empty. Read the base's own CI instead.
            return Ok(
                crate::ci_watch::source(self.project(), "the fix-forward base check")
                    .ok()
                    .map(|(gh, _)| {
                        !crate::ci_watch::base_red_jobs(&gh, &self.project().base, &ci_jobs)
                            .is_empty()
                    }),
            );
        }
        // A suite bound to a host kind cannot be read on another: the reading is unknown.
        if host_bound_elsewhere(red.failed.iter().chain(ci_jobs.iter())) {
            return Ok(None);
        }
        self.say(&format!(
            "batch #{batch_id}: checking the failing checks on the base before fix-forward"
        ));
        read(&["checkout", "--detach", "--force", &asm.base_tip])?;
        self.ev.probe_runs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        let reading = self.with_red_evidence(|| {
            let result = if self.lint_only_red(&failed) {
                self.lint_checks(def, wt, log_dir, &prefix)
            } else if let Some(mapped) = &mapped {
                self.run_local_with_base_excuses(
                    def,
                    mapped,
                    wt,
                    &asm.base_tip,
                    log_dir,
                    &prefix,
                    false,
                )
            } else if !ci_jobs.is_empty() {
                self.verify(def, &[], wt, &asm.base_tip, log_dir, &prefix)
            } else if crate::suites::can_run_alone(def, &red.failed, &red.failing) {
                self.run_alone(def, &red.failing, wt, log_dir, &prefix, true, true)
            } else {
                self.run_local_with_base_excuses(
                    def,
                    &failed,
                    wt,
                    &asm.base_tip,
                    log_dir,
                    &prefix,
                    false,
                )
            };
            if self.ci_infra_now() && !ci_jobs.is_empty() && mapped.is_none() {
                return None;
            }
            if result.green {
                return Some(false);
            }
            if !result.unfinished.is_empty() && result.failing.is_empty() {
                return None;
            }
            // Red on the base alone is the batch's red only when it is the same red: the same
            // failing tests, or for a suite that names none the same first error line (a different
            // failure proves nothing about this batch's red).
            let run = BaseRun::of(&result, &[], &prefix, log_dir, false);
            let same = base_proof(&RedShape::of(red), std::slice::from_ref(&run)).is_ok()
                || (mapped.is_some()
                    && run.finished
                    && reproduces_at_base(&RedShape::of(red), &result.failed, &result.failing));
            self.note_probe_run(run);
            Some(same)
        });
        crate::fixagent::restore(wt, branch, &asm.head)?;
        Ok(reading)
    }

    #[allow(clippy::too_many_arguments)]
    fn fix_round(
        &self,
        def: &mason_definition::Definition,
        batch: &Batch,
        asm: &Assembled,
        active: &[BatchTask],
        suites: &[String],
        red: &crate::suites::OverRun,
        log_dir: &Path,
        prefix: &str,
        batch_id: u64,
    ) -> Result<String, crate::fixagent::Failure> {
        use crate::fixagent::{gate, mechanical, remaining, restore, session, Failure};
        let wt = batch.int_wt;
        let member_heads: Vec<&str> = active.iter().map(|task| task.head.as_str()).collect();
        // A repair that touches a protected file, or has a weakening finding, is the trust
        // reviewer's to judge (#2940): approved, it goes on to verification like any repair;
        // an objection sets it aside, with the reviewer's words in the result and the batch note.
        let review = |found: &crate::protect::Inspection,
                      change: &crate::selfguard::Change,
                      head: &str|
         -> Result<(), String> {
            let plain = || {
                found
                    .protected
                    .first()
                    .map(|(path, why)| format!("protected path {path} ({why})"))
                    .or_else(|| {
                        found
                            .weakening
                            .first()
                            .map(crate::selfguard::describe_finding)
                    })
                    .unwrap_or_default()
            };
            let Some(cfg) = self
                .project()
                .self_cfg
                .as_ref()
                .filter(|c| c.review == crate::config::ReviewBy::Agent)
            else {
                return Err(plain());
            };
            let tasks: Vec<crate::trustreview::TaskText> = active
                .iter()
                .filter_map(|t| crate::trustreview::Subject::task_text(&self.d, t.id))
                .collect();
            let context = format!(
                "This is a repair made by a fix-forward agent for landing batch #{batch_id}, not \
                 a task's own change. The checks of the batch were red: {}.\n{}",
                red.failed.iter().cloned().collect::<Vec<_>>().join(", "),
                mason_landing::judge::tail(&red.notes.join("\n"), 40),
            );
            let subject = crate::trustreview::Subject::landing(
                &self.d,
                self.project(),
                wt,
                format!("batch #{batch_id}'s fix-forward repair"),
                crate::trustreview::Subject::repair_key(batch_id),
                u64::MAX - batch_id,
                tasks,
                context,
            );
            match crate::trustreview::judge(
                &subject,
                found,
                &change.files,
                &change.diff,
                head,
                cfg.review_model.as_deref(),
            ) {
                crate::trustreview::Judged::Approved(_) => Ok(()),
                crate::trustreview::Judged::Refused(text)
                | crate::trustreview::Judged::Unavailable(text) => Err(format!(
                    "{}; the reviewer set the repair aside: {text}",
                    plain()
                )),
            }
        };
        let gated = || -> Result<String, Failure> {
            let head = gate(
                self.project(),
                wt,
                batch.int_branch,
                &asm.base_tip,
                &member_heads,
                &asm.head,
                self.cfg.fix_max_lines,
                &review,
            )?;
            if let Some((path, why)) =
                append_only_violation(wt, &self.cfg.append_only, &asm.base_tip, &head)
                    .map_err(|e| Failure::Refused(e.to_string()))?
            {
                return Err(Failure::Refused(format!("append-only path {path}: {why}")));
            }
            Ok(head)
        };
        let check = || {
            gated().inspect_err(|f| {
                if matches!(f, Failure::Refused(_)) {
                    self.gate_refused
                        .store(true, std::sync::atomic::Ordering::SeqCst);
                }
            })
        };
        let timeout = self.cfg.fix_timeout;
        // The floor's base probe leaves HEAD detached. Attach it to this batch's own branch.
        let before = git::rev_parse(wt, "HEAD").map_err(|e| Failure::Refused(e.to_string()))?;
        let clean = git::run(wt, &["status", "--porcelain"])
            .map_err(|e| Failure::Refused(e.to_string()))?;
        if before != asm.head || !clean.is_empty() {
            return Err(Failure::Refused(
                "the worktree changed during the red checks".into(),
            ));
        }
        restore(wt, batch.int_branch, &asm.head).map_err(Failure::Refused)?;
        let failed: Vec<String> = red.failed.iter().cloned().collect();
        let commands: Vec<&str> = if self.lint_only_red(&failed) {
            failed
                .iter()
                .filter_map(|n| {
                    def.testing
                        .suite(&format!("{n}-fix"))
                        .map(|s| s.command.as_str())
                })
                .collect()
        } else {
            vec![]
        };
        let repair_lease = if commands.is_empty() {
            None
        } else {
            self.hold(
                def,
                crate::sched::needs_of(&crate::jobs::build_uses(), None),
                true,
            )
            .map_err(Failure::Unrepaired)?
        };
        let began = Instant::now();
        // The owner abandoning, forcing or pressing Land now ends the repair at once, not when
        // the rung does.
        let stop = || -> Option<String> {
            self.link
                .abandoned()
                .map(|why| format!("abandoned by the owner: {why}"))
                .or_else(|| self.cap_hit().then(|| cap_why(self.cfg.cause_cap)))
                .or_else(|| {
                    self.ledger_cleared().then(|| {
                        "the known-red ledger now holds every red test".to_string()
                    })
                })
                .or_else(|| {
                    (self.forced() || self.land_now())
                        .then(|| "stopped by the owner (Force or Land now on a member)".to_string())
                })
        };
        self.with_red_evidence(|| {
            let mut mechanical_notes = String::new();
            let mechanically_edited = mechanical(wt, &commands, began, timeout, Some(&stop))?;
            drop(repair_lease);
            if mechanically_edited {
                remaining(began, timeout)?;
                let head = check()?;
                // An ordinary round stops at lint if the mechanical edit was insufficient.
                let result = self.verify(def, suites, wt, &asm.base_tip, log_dir, &format!("{prefix}-mechanical"));
                if result.green && !self.forced() && !self.land_now() {
                    return check().and_then(|checked| {
                        if checked == head { Ok(head) }
                        else { Err(Failure::Refused("verification changed the fix commit".into())) }
                    });
                }
                if !result.failed.iter().any(|n| failed.contains(n))
                    || !self.lint_only_red(&result.failed.iter().cloned().collect::<Vec<_>>())
                    || self.take_service_error().is_some()
                {
                    return Err(Failure::Unrepaired(still_red_detail(&result.failed, &result.failing, &result.notes)));
                }
                mechanical_notes = mason_landing::judge::tail(&result.notes.join("\n"), 30);
            }
            if !commands.is_empty() {
                restore(wt, batch.int_branch, &asm.head).map_err(Failure::Refused)?;
            }
            let diff = git::run(wt, &["diff", "--no-ext-diff", "--no-textconv", &asm.base_tip, &asm.head])
                .map_err(|e| Failure::Unrepaired(e.to_string()))?;
            let world = self.d.world().map_err(|e| Failure::Unrepaired(e.to_string()))?;
            let tasks = active.iter().filter_map(|t| world.tasks.get(&TaskId(t.id)))
                .map(|t| format!("#{} {}\n{}", t.id.0, t.title, t.body)).collect::<Vec<_>>().join("\n\n");
            let failing = red.failing.iter().map(|(s, tests)| format!("{s}: {}", tests.join(", ")))
                .collect::<Vec<_>>().join("\n");
            let repo = crate::cifiles::site(self.project()).ok().map(|s| s.gh.repo().to_string());
            let pages = self.ev.ci_red_pages.lock().unwrap_or_else(|e| e.into_inner()).clone();
            let links = red_links(repo.as_deref(), &pages);
            let lint = self.ev.lint_where.lock().unwrap_or_else(|e| e.into_inner()).clone();
            let notes = mason_landing::judge::tail(&red.notes.join("\n"), 80);
            let context = format!(
                "Base: {}\nFailing suites: {}\n{failing}\nCI:{links}\nLint places:{lint}\n\n{notes}\n{mechanical_notes}\n\nTask descriptions\n{tasks}\n\nCombined diff\n{diff}",
                asm.base_tip, failed.join(", "),
            );
            let lease = self.hold(
                def, crate::sched::needs_of(&Default::default(), Some(&self.project().account)), true,
            ).map_err(Failure::Unrepaired)?;
            let repairable = crate::fixagent::repairable_protected(
                self.project(),
                wt,
                &asm.base_tip,
                &member_heads,
            );
            session(
                &self.d,
                self.project(),
                wt,
                batch_id,
                &context,
                &repairable,
                remaining(began, timeout)?,
                Some(&stop),
            )?;
            drop(lease);
            remaining(began, timeout)?;
            let head = check()?;
            self.say(&format!("batch #{batch_id}: verifying fix-forward commit {head}"));
            let result = self.verify(def, suites, wt, &asm.base_tip, log_dir, prefix);
            let verified = check()?;
            if verified != head {
                return Err(Failure::Refused("verification changed the fix commit".into()));
            }
            if !result.green || self.forced() || self.land_now() {
                return Err(Failure::Unrepaired(still_red_detail(&result.failed, &result.failing, &result.notes)));
            }
            Ok(head)
        })
    }

    /// Keep a run of the failing suites on the base alone: what a base red is proven by.
    fn note_probe_run(&self, run: BaseRun) {
        self.ev.probe_runs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(run);
    }

    /// True when the red is on the lint tier alone: every failed suite is one of its suites
    /// (#2039). Callers also require that no failing test and no mapped CI suite is involved.
    fn lint_only_red(&self, failed: &[String]) -> bool {
        let Some(tier) = self.cfg.tier("lint") else {
            return false;
        };
        !failed.is_empty() && failed.iter().all(|f| tier.suites.contains(f))
    }

    /// Run the failed suites on the base alone, with nothing of the batch: `Some(true)` when they
    /// are red there too, `Some(false)` when green, `None` when the base cannot be assembled or
    /// the run gave no result (a CI run that was cancelled or timed out is no result, #2510). The integration worktree is reused: the next round assembles again.
    #[allow(clippy::too_many_arguments)]
    fn red_at_base_alone(
        &self,
        def: &mason_definition::Definition,
        batch: &Batch,
        lock: &crate::daemon::RepoLock,
        failed: &[String],
        log_dir: &Path,
        batch_id: u64,
        rounds: usize,
    ) -> Option<bool> {
        let a = {
            let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
            batch.assemble(&[], &|_| {})
        }
        .ok()?;
        self.say(&format!(
            "batch #{batch_id} is red with a build failure that names no test: checking the base for the same before blaming anyone"
        ));
        let r = self.verify(
            def,
            failed,
            batch.int_wt,
            &a.base_tip,
            log_dir,
            &format!("b{batch_id}-r{rounds}-envbase"),
        );
        base_reading(r.green, self.ci_infra_now())
    }

    /// Where the lint pointed, for a parked task's reason, when every failed suite is in the
    /// lint tier; empty otherwise.
    fn lint_reason_places(&self, vr: &crate::suites::OverRun) -> String {
        let tier: Vec<String> = self
            .cfg
            .tier("lint")
            .map(|t| t.suites.clone())
            .unwrap_or_default();
        if vr.failed.is_empty() || !vr.failed.iter().all(|f| tier.contains(f)) {
            return String::new();
        }
        self.ev.lint_where
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Has a member still in the batch had its run ended by a cancel or a retry? The batch's
    /// running checks stop at once and the batch is formed again without it.
    fn departed(&self) -> bool {
        let dropped = self.dropped.lock().unwrap_or_else(|e| e.into_inner());
        let pairs: Vec<(TaskId, StepRunId)> = self
            .waits
            .iter()
            .filter(|w| self.member_tasks.contains(&w.task) && !dropped.contains(&w.task.0))
            .map(|w| (w.task, w.run))
            .collect();
        drop(dropped);
        run_departed(&self.d, &pairs)
    }

    /// Note that the members of `active` whose run ended are taken out of the batch.
    fn drop_left(&self, active: &[BatchTask]) {
        let mut dropped = self.dropped.lock().unwrap_or_else(|e| e.into_inner());
        for t in active.iter().filter(|t| self.left(t.id)) {
            dropped.insert(t.id);
        }
    }

    /// True when the task's landing run is no longer its open run (retried or canceled).
    fn left(&self, id: u64) -> bool {
        let Some(w) = self.waits.iter().find(|w| w.task.0 == id) else {
            return false;
        };
        match self.d.world() {
            Ok(world) => world.open_run(w.task) != Some(w.run),
            Err(_) => false,
        }
    }
}

/// A batch red reproduced on the assembled base. Only that commit was tested.
pub struct BaseReading<'a> {
    pub tested: &'a str,
    pub why: &'a str,
    pub vr: &'a crate::suites::OverRun,
    pub batch_id: u64,
    pub log_dir: &'a Path,
    pub members: &'a [BatchTask],
}

impl BaseReading<'_> {
    /// Return the batch note, leaving a moved or unreadable tip open for landing.
    pub fn record(&self, d: &Arc<Daemon>, pid: ProjectId) -> String {
        let Self { tested: commit, why, vr, batch_id, log_dir, members } = *self;
        let p = d.project(pid).expect("project exists");
        let tip = git::rev_parse(&p.path, &p.base_ref()).unwrap_or_else(|_| "unknown".into());
        if tip != commit {
            let note = format!(
                "batch #{batch_id}: stale reading, {} red at {commit}, unverified at tip {tip}, leaving landing open",
                red_check_names(vr)
            );
            tracing::warn!("{note}");
            return note;
        }
        d.landing.raise(pid, "redbase", "landing", &format!("{}: {why}", p.id));
        let open: Vec<(u64, String, mason_core::State)> = d
            .world()
            .map(|w| {
                w.tasks
                    .iter()
                    .filter(|(_, t)| t.project == pid)
                    .map(|(id, t)| (id.0, t.title.clone(), t.state))
                    .collect()
            })
            .unwrap_or_default();
        let names: Vec<String> = vr.failing.values().flatten().cloned().collect();
        let covering = open_fix_covering(&open, &names);
        let body = base_fix_body(
            why,
            batch_id,
            commit,
            &vr.failing,
            &vr.notes,
            log_dir,
            &open,
        );
        let globs: Vec<String> = d
            .current_def(pid)
            .testing
            .suites
            .iter()
            .filter(|s| vr.failed.contains(&s.name))
            .flat_map(|s| s.ci_jobs.iter().cloned())
            .collect();
        let ci_less: Vec<String> = d
            .current_def(pid)
            .testing
            .suites
            .iter()
            .filter(|s| vr.failed.contains(&s.name) && s.ci_jobs.is_empty())
            .map(|s| s.name.clone())
            .collect();
        let reason = crate::base_red_lift::with_trailer_suites(
            &format!("after batch #{batch_id} found the base red: {why}"),
            commit,
            &globs,
            &ci_less,
        );
        let ids: Vec<u64> = members.iter().map(|m| m.id).collect();
        if !crate::base_red_once::record_confirmed(
            d,
            pid,
            &crate::base_red_once::Confirmed {
                failing: &vr.failing,
                members: &ids,
                tip: commit,
                reason: &reason,
                body: &body,
                covering,
            },
        ) {
            let sig = (
                crate::base_fix_once::check_name(&vr.failed),
                crate::base_fix_once::first_error(&vr.notes),
            );
            self.freeze_base(d, pid, &reason, &body, covering, &sig);
        }
        d.poke();
        base_excused_note(batch_id, vr, why)
    }

    /// A red base freezes landing (only a fix passes) and files one urgent fix task, so the
    /// next batches do not each re-verify the same red and fail their tasks' land step with
    /// the same reason. A freeze already in force (CI's or post-land's) is left alone. A green
    /// union later lifts it.
    fn freeze_base(
        &self,
        d: &Arc<Daemon>,
        pid: ProjectId,
        why: &str,
        body: &str,
        covering: Option<u64>,
        sig: &(String, String),
    ) {
        let batch_id = self.batch_id;
        let tip = self.tested;
        let p = d.project(pid).expect("project exists");
        let held = d
            .store
            .freezes()
            .ok()
            .is_some_and(|v| v.iter().any(|f| f.project == p.id));
        if held {
            // A red already known keeps its one task: this batch's evidence goes onto it.
            let open: Vec<(u64, String, mason_core::State)> = d
                .world()
                .map(|w| {
                    w.tasks
                        .values()
                        .filter(|t| t.project == pid)
                        .map(|t| (t.id.0, t.title.clone(), t.state))
                        .collect()
                })
                .unwrap_or_default();
            if let Some(t) = crate::base_fix_once::open_for(&open, &sig.0, &sig.1) {
                crate::base_fix_once::add_evidence(
                    d,
                    t,
                    &crate::base_fix_once::evidence(batch_id, tip, why),
                );
            }
            return;
        }
        let fix = covering.or_else(|| {
            crate::base_fix_once::file_or_join(
                d, pid, &sig.0, &sig.1, tip, batch_id, why, body,
            )
        });
        let _ = d.store.set_freeze(&p.id, why, fix, now_ms());
    }

}

impl Runner {
    /// Split a red batch (decision 0387): run the suites over subsets of it (the integration
    /// branch rebuilt from each) until the task or tasks that reproduce the red are known.
    /// `mapped`: the local suites a CI red maps to; none: the batch's own suites. Returns
    /// what was found and, for each subset that was red, its tasks and its output.
    ///
    /// With `early` (and no `mapped`) the search is one of independent sub-batches
    /// ([`plan::pin_sub_batches`]): each half probes only the red set R (the failing tests by
    /// name, lint alone, the red CI jobs, or the red suites over its own pick), and a half that
    /// is green on R is finished with what `round` had not proven and lands at once.
    #[allow(clippy::too_many_arguments)]
    fn pin_red(
        &self,
        def: &mason_definition::Definition,
        batch: &Batch,
        lock: &crate::daemon::RepoLock,
        active: &[BatchTask],
        int_wt: &Path,
        log_dir: &Path,
        batch_id: u64,
        rounds: usize,
        mapped: Option<&[String]>,
        failed: &[String],
        alone: Option<&std::collections::BTreeMap<String, Vec<String>>>,
        guess: Option<u64>,
        early: Option<EarlyLand<'_>>,
        round: Option<RedRound<'_>>,
    ) -> (plan::Pin, Vec<SplitRun>) {
        let ids: Vec<u64> = active.iter().map(|t| t.id).collect();
        // A red that came from CI jobs alone (the local suites and lint were green over the whole
        // batch) is searched by those jobs alone: each half's CI run is judged by them and cut
        // short once they have answered, and nothing local runs. What remains after the culprit is
        // parked is verified in full by the next round before it lands, so nothing lands on a
        // half's narrow green.
        let ci_red = self
            .ci_red_first
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let focus: Option<Vec<String>> = (alone.is_none()
            && mapped.is_none()
            && self.cfg.mode.uses_candidate_ref()
            && !failed.is_empty()
            && failed.iter().all(|f| ci_red.contains(f)))
        .then(|| failed.to_vec());
        let _focus_guard = FocusGuard::set(&self.ci_focus, focus.clone());
        let focus_tag = focus
            .as_ref()
            .map_or(String::new(), |f| format!("|focus={}", f.join(",")));
        self.pin_cut
            .store(false, std::sync::atomic::Ordering::SeqCst);
        // A ledger write that excuses a red test ends this search: it is judging that test
        // (s3879). The caller starts it again on what is left.
        let excused_at_start = self.ledger_excused();
        let restarted = match self
            .hunt_restarts
            .load(std::sync::atomic::Ordering::SeqCst)
        {
            0 => String::new(),
            n => format!("-l{n}"),
        };
        self.interacts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        self.ev.probe_runs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        self.sub_notes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        let runs: Vec<SplitRun> = vec![];
        // A batch red only on the lint tier splits with lint alone (#2039): the cheap check names
        // the culprit in minutes.
        let lint_only = alone.is_none() && mapped.is_none() && self.lint_only_red(failed);
        // The search of independent sub-batches: a half that is green on R is finished and
        // lands while its sibling is searched. Only where something can land (`early`), and
        // never for a split of mapped CI suites.
        let sub_batches = mapped.is_none() && early.is_some();
        // What the red round proved over the union, for the finish of a half.
        let ledger: Option<Ledger> = round.as_ref().map(|r| {
            let mut l = Ledger::default();
            let project_test = self.legacy_cmd(def).map(|t| t.test);
            if r.delta || lint_only || self.ev.floor_red.load(std::sync::atomic::Ordering::SeqCst) {
                return l;
            }
            l.ci = focus.is_some();
            l.green = r
                .suites
                .iter()
                .filter(|n| !r.vr.failed.contains(*n))
                .cloned()
                .collect();
            let unfinished = !r.vr.unfinished.is_empty()
                || !r.vr.timed_out.is_empty()
                || self.ev.real_ci_red.load(std::sync::atomic::Ordering::SeqCst);
            if let (Some(a), false) = (alone, unfinished) {
                for name in a.keys() {
                    if def.testing.suite(name).is_some_and(|s| {
                        !crate::suites::stops_at_first_failure(s, project_test.as_deref())
                    }) {
                        l.except_r.insert(name.clone());
                    }
                }
            }
            l
        });
        // Subsets that passed R, with the tree that was probed: what a finish starts from.
        let greens: Mutex<HashMap<Vec<u64>, Green>> = Default::default();
        let mark_green = |subset: &[u64], a: &Assembled| {
            if sub_batches && !subset.is_empty() {
                let mut k = subset.to_vec();
                k.sort_unstable();
                let only_r = alone.is_some() || lint_only;
                let ran = if only_r {
                    vec![]
                } else {
                    self.probe_suites(def, batch, a, failed)
                };
                greens.lock().unwrap_or_else(|e| e.into_inner()).insert(
                    k,
                    Green {
                        a: a.clone(),
                        ran,
                        only_r,
                    },
                );
            }
        };
        // The worktrees of a split whose probes run side by side (#702): the batch's own, one
        // for the second half and one for the base alone beside them.
        let extra_batch = |suffix: &str| -> (PathBuf, String) {
            let mut n = int_wt.as_os_str().to_owned();
            n.push(suffix);
            (PathBuf::from(n), format!("{}{suffix}", batch.int_branch))
        };
        let (int_wt_b, int_branch_b) = extra_batch("-half");
        let (int_wt_c, int_branch_c) = extra_batch("-base");
        let batch_b = Batch {
            int_wt: &int_wt_b,
            int_branch: &int_branch_b,
            ..batch.clone()
        };
        let batch_c = Batch {
            int_wt: &int_wt_c,
            int_branch: &int_branch_c,
            ..batch.clone()
        };
        let _extra = ExtraWorktrees {
            repo: &self.project().path,
            lock,
            items: vec![
                (int_wt_b.clone(), int_branch_b.clone()),
                (int_wt_c.clone(), int_branch_c.clone()),
            ],
        };
        let set_up = [
            std::cell::Cell::new(true),
            std::cell::Cell::new(false),
            std::cell::Cell::new(false),
        ];
        // Assemble a subset into a worktree (or take the tree given) and see whether it must
        // run at all.
        let prepare = |subset: &[u64],
                       slot: usize,
                       tried: &mut usize,
                       pre: Option<Assembled>|
         -> Prep {
            let (b, wt): (&Batch, &Path) = match slot {
                0 => (batch, int_wt),
                1 => (&batch_b, &int_wt_b),
                _ => (&batch_c, &int_wt_c),
            };
            let sub: Vec<BatchTask> = active
                .iter()
                .filter(|t| subset.contains(&t.id) && !self.left(t.id))
                .cloned()
                .collect();
            let a = match pre {
                Some(a) => Ok(a),
                None => {
                    let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
                    b.assemble(&sub, &|_| {})
                }
            };
            // A base that cannot be checked out keeps the old answer (the base's), not a blame.
            let Ok(a) = a else {
                return Prep::Done(subset.is_empty(), None, None);
            };
            // A checkout made for a probe has the definition's worktree setup, as the batch's.
            if !set_up[slot].replace(true) {
                if let Err(e) = crate::jobs::setup_checkout(def, wt) {
                    tracing::warn!(batch = batch_id, "{e}");
                }
            }
            if self.yield_now() {
                // The search stops here; the caller sees it and leaves the batch.
                self.pin_cut
                    .store(true, std::sync::atomic::Ordering::SeqCst);
                return Prep::Done(false, None, None);
            }
            if self.ledger_excused() != excused_at_start {
                return Prep::Done(false, None, None);
            }
            // The CI could not say (an earlier run of this search gave no answer): the search is
            // over, and the caller leaves the batch with that reason. Nothing more is run.
            if self.ev.service_error
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_some()
            {
                return Prep::Done(false, None, None);
            }
            let run_key = mason_store::batch_run_key(
                &sub.iter()
                    .map(|t| (t.id, t.head.clone()))
                    .collect::<Vec<_>>(),
            );
            let run_filter = format!(
                "split{}|alone={:?}|mapped={:?}|failed={}|narrow={}{focus_tag}{restarted}",
                if lint_only { "|lint-only" } else { "" },
                alone,
                mapped,
                failed.join(","),
                self.narrow_tag()
            );
            // Every subset the search considers counts, a reused one too: a restarted daemon
            // replays the search over the kept verdicts and must name the run still out (its
            // step host, its node job) the way the dead one did (#2089).
            *tried += 1;
            let unchanged_definition =
                definition_selection::unchanged_definition(wt, &a.base_tip, &a.head);
            if let Some(r) = unchanged_definition
                .then(|| self.cached_run(&a.base_tip, &run_key, &run_filter, true))
                .flatten()
            {
                self.say(&format!(
                    "batch #{batch_id} is red: reusing an earlier run of {} task(s)",
                    subset.len()
                ));
                self.note_probe_run(BaseRun::of(
                    &r,
                    subset,
                    &format!("b{batch_id}-r{rounds}-bis{}{restarted}", *tried),
                    log_dir,
                    true,
                ));
                if r.green {
                    mark_green(subset, &a);
                }
                return Prep::Done(
                    !r.green,
                    (!r.green).then_some(r.notes),
                    Some(Box::new(r.test_report)),
                );
            }
            let which = if subset.is_empty() {
                "the base alone".to_string()
            } else {
                subset
                    .iter()
                    .map(|t| format!("#{t}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            let how = alone.map_or(String::new(), |a| {
                format!(
                    "bisecting on {} failing test(s); ",
                    a.values().map(Vec::len).sum::<usize>()
                )
            });
            let how = if lint_only {
                "red on lint only: splitting with lint alone; ".to_string()
            } else {
                how
            };
            self.say(&format!(
                "batch #{batch_id} is red: {how}splitting it to find the task (run {tried}: {which})",
                tried = *tried
            ));
            Prep::Run(Box::new(SplitJob {
                subset: subset.to_vec(),
                a,
                run_key,
                run_filter,
                prefix: format!("b{batch_id}-r{rounds}-bis{}{restarted}", *tried),
                wt: wt.to_path_buf(),
            }))
        };
        // The suites a probe runs when it cannot run the red tests by name: the red suites over
        // the subset's own pick, not the union's whole selection (P2).
        let probe_set = |j: &SplitJob| -> Vec<String> {
            if sub_batches {
                self.probe_suites(def, batch, &j.a, failed)
            } else {
                self.suites_for(def, batch, &j.a)
            }
        };
        // Run an assembled subset to its verdict and keep it. Reads only: several of these can
        // run at once, each in its own worktree.
        let execute = |j: &SplitJob| -> crate::suites::OverRun {
            // Build the subset and run only the failing tests. A build that fails or a run
            // that cannot tell names no test: that is no proof of the same red, so the
            // whole suites run, as before.
            let small =
                alone.map(|a| self.run_alone(def, a, &j.wt, log_dir, &j.prefix, true, false));
            let r = match small {
                Some(r) if r.green || !r.failing.is_empty() => r,
                _ => match mapped {
                    Some(m) => self.run_local(def, m, &j.wt, &j.a.base_tip, log_dir, &j.prefix),
                    // Red on lint only (#2039): a subset needs only the lint tier to tell, the
                    // base alone too. It ran the lint suite once more through the suites' own
                    // judge, whose pattern a clean lint never matches: a green base read red
                    // (batch #1601, 2026-12-15).
                    None if lint_only => self.lint_checks(def, &j.wt, log_dir, &j.prefix),
                    // The base alone (`plan::pin` asks when every task was red alone): a base
                    // has no diff to select suites by, so it runs the ones that were red.
                    None if j.subset.is_empty() => {
                        self.verify(def, failed, &j.wt, &j.a.base_tip, log_dir, &j.prefix)
                    }
                    None => {
                        let s = probe_set(j);
                        self.verify(def, &s, &j.wt, &j.a.base_tip, log_dir, &j.prefix)
                    }
                },
            };
            // A build failure of the machine's, naming no test, proves nothing about the subset:
            // it is run once more before the search takes it for a red.
            let r = if !r.green && alone.is_none() && !j.subset.is_empty() && env_build_red(&r) {
                self.say(&format!(
                    "batch #{batch_id} is red: a build failure that names no test in a split run, running it once more"
                ));
                let again = match mapped {
                    Some(m) => self.run_local(def, m, &j.wt, &j.a.base_tip, log_dir, &j.prefix),
                    None if lint_only => self.lint_checks(def, &j.wt, log_dir, &j.prefix),
                    None => {
                        let s = probe_set(j);
                        self.verify(def, &s, &j.wt, &j.a.base_tip, log_dir, &j.prefix)
                    }
                };
                if again.green || !env_build_red(&again) {
                    again
                } else {
                    r
                }
            } else {
                r
            };
            // A CI that gave no answer (cancelled, timed out, failed to start, a lost runner) says
            // nothing about this subset: it is run once more, and when it again gives none the
            // search ends with the batch waiting, so no task is blamed for the runner's failure.
            let r = if !r.green && alone.is_none() && self.ci_infra_now() {
                self.say(&format!(
                    "batch #{batch_id}: CI gave no answer in a split run, running it once more"
                ));
                let again = match mapped {
                    Some(m) => self.run_local(def, m, &j.wt, &j.a.base_tip, log_dir, &j.prefix),
                    None if lint_only => self.lint_checks(def, &j.wt, log_dir, &j.prefix),
                    None if j.subset.is_empty() => {
                        self.verify(def, failed, &j.wt, &j.a.base_tip, log_dir, &j.prefix)
                    }
                    None => {
                        let s = probe_set(j);
                        self.verify(def, &s, &j.wt, &j.a.base_tip, log_dir, &j.prefix)
                    }
                };
                if again.green || !self.ci_infra_now() {
                    again
                } else {
                    let why = self.ev.ci_infra
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .clone()
                        .unwrap_or_default();
                    let why = format!(
                        "batch #{batch_id}: CI could not verify a split run ({why}), twice; that is the runner's or GitHub's, not a task's: nobody is blamed and the batch waits"
                    );
                    self.d.landing.raise(
                        self.pid,
                        "environment",
                        "landing",
                        &format!("{}: {why}", self.project().id),
                    );
                    self.d.poke();
                    self.fail_service(why);
                    return again;
                }
            } else {
                r
            };
            self.keep_run(&j.a.base_tip, &j.run_key, &j.run_filter, &r);
            self.note_probe_run(BaseRun::of(&r, &j.subset, &j.prefix, log_dir, false));
            // A run that went the whole way green.
            if r.green && mapped.is_none() {
                mark_green(&j.subset, &j.a);
            }
            r
        };
        let note_red = |runs: &mut Vec<SplitRun>, subset: &[u64], notes: Vec<String>| {
            let mut k = subset.to_vec();
            k.sort_unstable();
            runs.push((k, notes));
        };
        // Both halves of a split at once, when every suite it can run goes off this machine, to
        // GitHub or a node (#702); a search of sub-batches always asks them together.
        let side_by_side = sub_batches || {
            let mut names: std::collections::BTreeSet<&String> = failed.iter().collect();
            names.extend(mapped.into_iter().flatten());
            names.extend(alone.into_iter().flat_map(|a| a.keys()));
            !names.is_empty()
                && names.into_iter().all(|n| {
                    def.testing.suite(n).is_some_and(|s| {
                        crate::remote::executor_for(
                            &self.d,
                            &self.project().id,
                            crate::remote::Kind::Suite,
                            Some((None, s)),
                        )
                        .is_off_machine()
                    })
                })
        };
        let runs = std::cell::RefCell::new(runs);
        let tried = std::cell::Cell::new(0usize);
        // Set while a half is probed again because a sibling landed and moved the base: that is
        // a new question over a new base, not a rerun of a kept verdict, and its row says so.
        let moved_base = std::cell::Cell::new(false);
        // "split run k of ~K" (#2658): K is `plan::bisect`'s bound for these candidates; a search that needs more runs raises it. Reporting only.
        let split_k = std::cell::Cell::new(0u64);
        let split_total = std::cell::Cell::new(plan::bisect_bound(ids.len()) as u64);
        crate::batch_progress::mark_split(batch_id, split_total.get());
        self.note(
            StepId::FindingCause,
            &format!("split search: ~{} runs", split_total.get()),
            Some((0, split_total.get(), "split runs", true)),
        );
        // Keep each run of the search for the batch's detail (#1568): a failed write changes
        // nothing about the search.
        let keep = |subset: &[u64], red: bool, why: String, report: Option<&red_tests::Report>| {
            split_k.set(split_k.get() + 1);
            split_total.set(split_total.get().max(split_k.get()));
            crate::batch_progress::split_run(batch_id, split_k.get(), split_total.get());
            self.note(
                StepId::FindingCause,
                &format!("split run {} of ~{}", split_k.get(), split_total.get()),
                Some((split_k.get(), split_total.get(), "split runs", true)),
            );
            if let Ok(index) =
                self.d
                    .store
                    .add_batch_split(batch_id, rounds as u64, subset, red, &why, now_ms())
            {
                if let Some(report) = report {
                    red_tests::record(
                        &self.d.store,
                        batch_id,
                        report,
                        TestRun::Split {
                            index,
                            base: subset.is_empty(),
                        },
                    );
                }
            }
            // The verdict is kept (here and in `batch_runs`): a restart from now on replays it.
            self.point("batch_split_verdict");
        };
        // The failing tests each red run named, by subset, so a run alone can be compared with
        // the base's (#2397). A run read from an earlier result names none.
        let names: std::cell::RefCell<HashMap<Vec<u64>, std::collections::BTreeSet<String>>> =
            Default::default();
        // Every failing test a subset showed is failing on the base too: the base is run (a run
        // already made is reused) and its named failures compared. Names missing on either side
        // prove nothing, and the answer is no.
        let mut shares = |sub: &[u64], red: &mut dyn FnMut(&[u64]) -> bool| -> bool {
            let _ = red(&[]);
            let mut k = sub.to_vec();
            k.sort_unstable();
            let n = names.borrow();
            match (n.get(&Vec::<u64>::new()), n.get(&k)) {
                (Some(b), Some(s)) => !b.is_empty() && !s.is_empty() && s.is_subset(b),
                _ => false,
            }
        };
        // Run prepared subsets, the first here and the others each on a thread of its own, and
        // keep their verdicts. `true`: red.
        let run_sets = |preps: Vec<Prep>, sets: &[Vec<u64>]| -> Vec<bool> {
            let run = |p: &Prep| match p {
                Prep::Run(j) => Some(execute(j)),
                Prep::Done(..) => None,
            };
            let run = &run;
            let results: Vec<Option<crate::suites::OverRun>> = std::thread::scope(|sc| {
                let handles: Vec<_> = preps
                    .iter()
                    .skip(1)
                    .map(|p| sc.spawn(move || run(p)))
                    .collect();
                let mut out = vec![preps.first().and_then(run)];
                out.extend(handles.into_iter().map(|h| h.join().ok().flatten()));
                out
            });
            let mut out = vec![];
            for ((p, r), sub) in preps.iter().zip(results).zip(sets) {
                match (p, r) {
                    (Prep::Done(red, notes, report), _) => {
                        keep(
                            sub,
                            *red,
                            split_why(*red, "an earlier result", notes.as_deref()),
                            report.as_deref(),
                        );
                        if let Some(n) = notes {
                            note_red(&mut runs.borrow_mut(), sub, n.clone());
                        }
                        out.push(*red);
                    }
                    (Prep::Run(_), Some(r)) => {
                        keep(
                            sub,
                            !r.green,
                            split_why(
                                !r.green,
                                if moved_base.get() {
                                    "rerun on the moved base"
                                } else {
                                    "run"
                                },
                                Some(&r.notes),
                            ),
                            Some(&r.test_report),
                        );
                        if !r.green {
                            note_red(&mut runs.borrow_mut(), sub, r.notes.clone());
                            let mut k = sub.clone();
                            k.sort_unstable();
                            names.borrow_mut().insert(
                                k,
                                r.failing
                                    .iter()
                                    .flat_map(|(s, ts)| ts.iter().map(move |t| format!("{s}::{t}")))
                                    .collect(),
                            );
                        }
                        out.push(!r.green);
                    }
                    // A run that panicked proves nothing: not red.
                    (Prep::Run(_), None) => out.push(false),
                }
            }
            out
        };
        // Probe up to three sets at once, each in a worktree of its own.
        let red_many = |sets: &[Vec<u64>]| -> Vec<bool> {
            let mut t = tried.get();
            let preps: Vec<Prep> = sets
                .iter()
                .take(3)
                .enumerate()
                .map(|(slot, s)| prepare(s, slot, &mut t, None))
                .collect();
            tried.set(t);
            run_sets(preps, sets)
        };
        let red = |subset: &[u64]| -> bool {
            red_many(&[subset.to_vec()])
                .first()
                .copied()
                .unwrap_or(false)
        };
        let red_pair = |x: &[u64], y: &[u64]| -> (bool, bool) {
            let r = red_many(&[x.to_vec(), y.to_vec()]);
            (r[0], r[1])
        };
        let early = std::cell::RefCell::new(early);
        let gone: std::cell::RefCell<Vec<u64>> = Default::default();
        // The search must stop: an update is waiting, or the CI gave no answer.
        let halt = || {
            self.race_fix_won()
                || self.cap_hit()
                || self.ledger_excused() != excused_at_start
                || self.pin_cut.load(std::sync::atomic::Ordering::SeqCst)
                || self.ev.service_error
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .is_some()
        };
        let finishes = std::cell::Cell::new(0usize);
        // A sub-batch that was green on R: run what the red round had not proven (with lint and
        // the build) and land it.
        let finish = |half: &[u64]| -> plan::Finished {
            use mason_landing::plan::Finished as F;
            if halt() {
                return F::Left;
            }
            let mut k = half.to_vec();
            k.sort_unstable();
            let Some(probed) = greens
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&k)
                .cloned()
            else {
                return F::Left;
            };
            let names = k
                .iter()
                .map(|t| format!("#{t}"))
                .collect::<Vec<_>>()
                .join(", ");
            let note = |line: String| {
                self.say(&format!("batch #{batch_id}: {line}"));
                self.sub_notes
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push(format!("sub-batch {names}: {line}"));
            };
            let mut guard = early.borrow_mut();
            let Some((tested, on_early)) = guard.as_mut() else {
                return F::Left;
            };
            // The members still in the batch: what already landed holds nobody back.
            let rest: Vec<BatchTask> = active
                .iter()
                .filter(|t| !gone.borrow().contains(&t.id))
                .cloned()
                .collect();
            let sub: Vec<BatchTask> = rest
                .iter()
                .filter(|t| k.contains(&t.id) && !self.left(t.id))
                .cloned()
                .collect();
            // The half as it stands on the base now, in the batch's own worktree.
            let a = {
                let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
                batch.assemble(&sub, &|_| {})
            };
            let Ok(a) = a else {
                return F::Left;
            };
            if !self.early_ok(def, batch, &rest, &k, &a, tested) {
                note(
                    "cannot land ahead of the rest of the batch now; it stays for the next round"
                        .into(),
                );
                return F::Left;
            }
            // The base moved since R was run on it (a sibling landed): R runs again on top of
            // what landed, the cheap guard against two halves that break it together.
            if a.base_tip != probed.a.base_tip {
                note("the base moved since its probe: running the red test(s) again on top of what landed".into());
                let mut t = tried.get();
                let p = prepare(&k, 0, &mut t, Some(a.clone()));
                tried.set(t);
                moved_base.set(true);
                let again = run_sets(vec![p], std::slice::from_ref(&k))[0];
                moved_base.set(false);
                if again {
                    note("red on the red test(s) with what landed before it".into());
                    return F::RedOnR;
                }
                if halt() {
                    return F::Left;
                }
            }
            let own = self.suites_for(def, batch, &a);
            let (remaining, proven) = match &ledger {
                Some(l) => l.split(&own, &probed.ran, probed.only_r),
                None => (own.clone(), vec![]),
            };
            let outside = self.cfg.mode.uses_candidate_ref();
            let ci_proven = ledger.as_ref().is_some_and(|l| l.ci);
            let n = finishes.get() + 1;
            finishes.set(n);
            let prefix = format!("b{batch_id}-r{rounds}-fin{n}");
            let run_key = mason_store::batch_run_key(
                &sub.iter()
                    .map(|t| (t.id, t.head.clone()))
                    .collect::<Vec<_>>(),
            );
            let proven_note = if proven.is_empty() {
                String::new()
            } else {
                format!(
                    "; left out as already green in the red round over a tree with all of them: {}",
                    proven.join(", ")
                )
            };
            let r = if remaining.is_empty() && (!outside || ci_proven) {
                // R was all that was left: lint and the build floor still run before it lands.
                note(format!(
                    "green on the red test(s), nothing else left to run{proven_note}: lint and the build, then landing"
                ));
                let mut r = self.lint_checks(def, int_wt, log_dir, &prefix);
                if r.green {
                    let f = self.build_floor(def, int_wt, &a.base_tip, log_dir, &prefix);
                    r.green = f.green;
                    r.failed.extend(f.failed);
                    r.notes.extend(f.notes);
                }
                r
            } else {
                note(format!(
                    "green on the red test(s); finishing with {}{proven_note}",
                    if remaining.is_empty() {
                        "CI".to_string()
                    } else {
                        remaining.join(", ")
                    }
                ));
                let filter = format!(
                    "finish|{}|ci={outside}|narrow={}",
                    remaining.join(","),
                    self.narrow_tag()
                );
                let unchanged_definition =
                    definition_selection::unchanged_definition(int_wt, &a.base_tip, &a.head);
                match unchanged_definition
                    .then(|| self.cached_run(&a.base_tip, &run_key, &filter, false))
                    .flatten()
                {
                    Some(r) => r,
                    None => {
                        // The finish judges the whole of what is left, CI included: the focus
                        // on the red jobs is for the probes.
                        let saved = self
                            .ci_focus
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .take();
                        let r = self.verify(def, &remaining, int_wt, &a.base_tip, log_dir, &prefix);
                        *self.ci_focus.lock().unwrap_or_else(|e| e.into_inner()) = saved;
                        // Whether this finish ran whole (#2388) or was covered by an earlier
                        // whole run of the batch: the batch note says which.
                        for n in r.notes.iter().filter(|n| {
                            n.starts_with("forced whole run: ")
                                || n.contains(crate::whole_every::COVERED)
                        }) {
                            note(n.clone());
                        }
                        self.keep_run(&a.base_tip, &run_key, &filter, &r);
                        r
                    }
                }
            };
            if halt() {
                return F::Left;
            }
            if !r.green {
                note("red in what it still had to run: not landed".into());
                keep(
                    &k,
                    true,
                    split_why(true, "finish run", Some(&r.notes)),
                    Some(&r.test_report),
                );
                note_red(&mut runs.borrow_mut(), &k, r.notes.clone());
                return F::RedElsewhere;
            }
            keep(
                &k,
                false,
                format!("green (finish run{proven_note})"),
                Some(&r.test_report),
            );
            // The red test(s) again over the tree a moved base was folded into (P4); lint alone
            // is the whole of R for a lint-only split, and the finish ran it.
            let rerun_r = |prefix: &str| -> bool {
                let tip = git::rev_parse(&self.project().path, &batch.base_ref())
                    .unwrap_or_else(|_| a.base_tip.clone());
                let head = git::rev_parse(int_wt, "HEAD").unwrap_or_else(|_| a.head.clone());
                let job = SplitJob {
                    subset: k.clone(),
                    a: Assembled {
                        base_tip: tip,
                        head,
                        ..a.clone()
                    },
                    run_key: run_key.clone(),
                    run_filter: format!(
                        "split|moved|alone={:?}|failed={}|narrow={}",
                        alone,
                        failed.join(","),
                        self.narrow_tag()
                    ),
                    prefix: format!("{prefix}-r"),
                    wt: int_wt.to_path_buf(),
                };
                // A run the cap stopped proves nothing.
                !execute(&job).green || self.cap_hit()
            };
            let red_again: Option<&dyn Fn(&str) -> bool> =
                (!lint_only).then_some(&rerun_r as &dyn Fn(&str) -> bool);
            match self.land_early(
                def, batch, lock, &rest, log_dir, batch_id, rounds, &k, &a, tested, red_again,
            ) {
                Some((commit, onto)) => {
                    gone.borrow_mut().extend_from_slice(&k);
                    crate::whole_every::Cover::advance(
                        &mut self.whole_cover.lock().unwrap_or_else(|e| e.into_inner()),
                        &onto,
                        &commit,
                    );
                    on_early(&k, commit, onto);
                    F::Landed
                }
                None => {
                    note("could not land; it stays for the next round".into());
                    F::Left
                }
            }
        };
        if sub_batches {
            let mut probe = |sets: &[Vec<u64>]| red_many(sets);
            let mut fin = |half: &[u64]| finish(half);
            let mut ops = plan::SubOps {
                probe: &mut probe,
                finish: &mut fin,
                halt: &halt,
            };
            // Every red test already on the ledger as red on the base: no run asks again.
            let known = match alone {
                Some(a) if !a.is_empty() => {
                    let now = now_ms();
                    // What this batch's own run said of each red test: an entry whose
                    // recorded error reads differently is not this red.
                    let seen = crate::batch_red_tests::read(&self.d.store, batch_id);
                    let all = a.iter().all(|(suite, tests)| {
                        let seen: Vec<(String, String)> = seen
                            .iter()
                            .filter(|r| &r.suite == suite)
                            .map(|r| (r.name.clone(), r.first_failure_line.clone()))
                            .collect();
                        // A quarantine matches by name; a base entry by its error. A member's
                        // own tests are its to answer for (s3748).
                        let own = crate::autoquarantine::fixed_by(&self.d.store, suite, &ids, now);
                        let rows: Vec<(String, String)> =
                            crate::knownred::known_at_time(&self.d.store, suite, now)
                                .into_iter()
                                .filter(|k| !own.contains(&k.test))
                                .map(|k| (k.test, k.base_error.unwrap_or_default()))
                                .collect();
                        crate::knownred::base_red_as_recorded(&rows, tests, &seen)
                    });
                    if all {
                        plan::BaseKnown::Red
                    } else {
                        plan::BaseKnown::Unknown
                    }
                }
                _ => plan::BaseKnown::Unknown,
            };
            let (found, handed_over) = plan::pin_sub_batches_bounded(
                &ids,
                guess,
                // Only a run of the failing tests alone shows the same red on the base.
                alone.is_some(),
                known,
                plan::SEARCH_RUN_CAP,
                &mut ops,
            );
            if handed_over {
                self.say(&format!(
                    "batch #{batch_id} is red: the search used its {} runs; the rest is left to the blame",
                    plan::SEARCH_RUN_CAP
                ));
            }
            {
                let mut with = self.interacts.lock().unwrap_or_else(|e| e.into_inner());
                for (t, landed) in found.interacts {
                    with.insert(t, landed);
                }
            }
            return (found.pin, runs.into_inner());
        }
        // The search of the old shape (mapped CI suites, timeouts, blame by impact): nothing
        // lands while it goes on.
        let mut red = red;
        let mut red_pair = red_pair;
        // A small batch on suites that run off this Mac: each member but the last alone, all
        // at once, instead of halving (probe k of N, in the split progress). The runner takes
        // three sets at a time, so a batch of four fits in one round.
        let probe_members = side_by_side && ids.len() > 1 && ids.len() <= plan::MEMBER_PROBE_MAX;
        let mut red_probe = |sets: &[Vec<u64>]| -> Vec<bool> {
            let n = sets.len();
            let mut out = red_many(sets);
            out.resize(n, false);
            out
        };
        // Nothing lands early on this path: the sub-batch search above is the one that does.
        let mut passed = |_: &[u64]| {};
        let found = if let [one] = ids[..] {
            // One task blamed by impact: it is run before it is parked (#2397).
            plan::pin_single(one, &mut red, &mut shares)
        } else {
            plan::pin_early_probed(
                &ids,
                guess,
                &mut red,
                probe_members
                    .then_some(&mut red_probe as &mut dyn FnMut(&[Vec<u64>]) -> Vec<bool>),
                side_by_side
                    .then_some(&mut red_pair as &mut dyn FnMut(&[u64], &[u64]) -> (bool, bool)),
                &mut passed,
                // Only a run of the failing tests alone shows the same red on the base.
                alone.is_some(),
                &mut shares,
            )
        };
        // After an early landing the base has moved under the search, and the verdict that a
        // group is red together may be from before the move: it is blamed only when it is
        // still red on the base as it is now. One that is not stays for the next round.
        let found = match found {
            plan::Pin::Groups(mut g) if !gone.borrow().is_empty() => {
                // The base is asked once before a group is blamed on it (#2397): only a run of
                // the failing tests alone shows the same red there.
                if alone.is_some() && g.iter().any(|g| g.len() > 1) && red(&[]) {
                    return (plan::Pin::Base, runs.into_inner());
                }
                g.retain(|g| g.len() == 1 || red(g));
                plan::Pin::Groups(g)
            }
            f => f,
        };
        // An update is waiting and the search reached its answer (#2014): what remains after
        // the blamed tasks lands now when the split's own runs proved exactly it green over this
        // base; otherwise the batch yields with the verdicts kept.
        if self.yield_now() && !self.pin_cut.load(std::sync::atomic::Ordering::SeqCst) {
            if let plan::Pin::Groups(g) = &found {
                let blamed: Vec<u64> = g.iter().flatten().copied().collect();
                let rest: Vec<u64> = ids
                    .iter()
                    .copied()
                    .filter(|i| !blamed.contains(i))
                    .collect();
                if !rest.is_empty() {
                    passed(&rest);
                }
            }
        }
        (found, runs.into_inner())
    }

    /// What a probe of a sub-batch runs when the red tests cannot be run by name (P2): the red
    /// suites over the sub-batch's own pick, or everything its selection names when none of the
    /// red names is a suite (a CI job's, say).
    fn probe_suites(
        &self,
        def: &mason_definition::Definition,
        batch: &Batch,
        a: &Assembled,
        failed: &[String],
    ) -> Vec<String> {
        let mut all = self.suites_for(def, batch, a);
        // An immune batch's regression set is added to its verification by the batch itself, not
        // by the pick (decision 2756): a probe of a half must run it too, or every half reads
        // green and the red task lands (regression_set).
        let reg = "regression".to_string();
        if failed.contains(&reg) && def.testing.suite(&reg).is_some() && !all.contains(&reg) {
            all.push(reg);
        }
        let red: Vec<String> = all.iter().filter(|n| failed.contains(n)).cloned().collect();
        if red.is_empty() {
            all
        } else {
            red
        }
    }

    /// Did the last CI verdict say nothing about the change (every failed job infrastructure)?
    fn ci_infra_now(&self) -> bool {
        self.ev.ci_infra
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some()
    }

    /// The run a rerun's green rests on (decision 2625): nothing lands on a filtered run alone.
    /// When the failing tests passed alone (`alone_green`) and the logs name their binaries,
    /// those binaries whole; else the suites of `rerun` whole. The run, and the batch note's
    /// line for when it is green. `round` is the round's run prefix (`b12-r1`).
    #[allow(clippy::too_many_arguments)]
    fn confirm_rerun(
        &self,
        def: &mason_definition::Definition,
        vr: &crate::suites::OverRun,
        rerun: &[String],
        alone_green: bool,
        wt: &Path,
        base: &str,
        log_dir: &Path,
        round: &str,
        run_key: &str,
    ) -> (crate::suites::OverRun, String) {
        let batch_id = self.batch_id.load(std::sync::atomic::Ordering::SeqCst);
        let red = vr.failed.iter().cloned().collect::<Vec<_>>().join(", ");
        let narrow = if alone_green {
            self.narrow_rerun(def, vr, log_dir)
        } else {
            None
        };
        match &narrow {
            Some(n) => {
                self.say(&format!(
                    "batch #{batch_id}: the failing tests pass alone; rerunning {} test binary(ies) ({}) instead of the whole suite",
                    n.binaries,
                    n.flags.join("; ")
                ));
                *self.cut_rest.lock().unwrap_or_else(|e| e.into_inner()) = n.cut.clone();
                let _cut_guard = CutGuard(&self.cut_rest);
                let r = self.verify_kept(
                    &n.def,
                    rerun,
                    wt,
                    base,
                    log_dir,
                    &format!("{round}xb"),
                    run_key,
                    &format!("rerun-bin|{}|{}", rerun.join(","), n.flags.join(";")),
                );
                let note = format!(
                    "{red} was red once and green on rerun of binaries: rerun of {} binary(ies) ({}); every other test binary of run {round} passed on this tree and is credited",
                    n.binaries,
                    n.flags.join("; ")
                );
                (r, note)
            }
            None => {
                let r = self.verify_kept(
                    def,
                    rerun,
                    wt,
                    base,
                    log_dir,
                    &format!("{round}x"),
                    run_key,
                    &format!("rerun|{}", rerun.join(",")),
                );
                (r, format!("{red} was red once and green on a rerun"))
            }
        }
    }

    /// The rerun of only the test binaries that held the failing tests (#2875): for every red
    /// suite, a cargo suite whose first run reached its end (no time-out, not stopping at its
    /// first failing binary, so the other binaries ran and passed) and whose logs name the
    /// binary of each failing test. `None` for anything else: the whole suite reruns.
    fn narrow_rerun(
        &self,
        def: &mason_definition::Definition,
        vr: &crate::suites::OverRun,
        log_dir: &Path,
    ) -> Option<NarrowRerun> {
        if vr.failed.is_empty()
            || !vr.unfinished.is_empty()
            || !vr.timed_out.is_empty()
            || self.ev.real_ci_red.load(std::sync::atomic::Ordering::SeqCst)
        {
            return None;
        }
        let project_test = self.legacy_cmd(def).map(|t| t.test);
        let mut out = def.clone();
        let mut cut = BTreeMap::new();
        let (mut binaries, mut flags) = (0, vec![]);
        for name in &vr.failed {
            let tests = vr.failing.get(name).filter(|t| !t.is_empty())?;
            let suite = def.testing.suite(name)?;
            if crate::suites::stops_at_first_failure(suite, project_test.as_deref()) {
                return None;
            }
            let filled = crate::suites::with_project_test(suite, project_test.as_deref()).ok()?;
            let (narrow, f) = crate::cargo_targets::binaries_of(&filled, log_dir, tests)?;
            binaries += f
                .split_whitespace()
                .filter(|w| matches!(*w, "--test" | "--bin" | "--lib"))
                .count();
            flags.push(format!("{name}: {f}"));
            let slot = out.testing.suites.iter_mut().find(|x| x.name == *name)?;
            *slot = narrow.clone();
            cut.insert(
                name.clone(),
                CutRest {
                    suite: narrow,
                    rest: vec![],
                    note: format!(
                        "{name}: rerun of the binaries that held the failing tests ({f})"
                    ),
                },
            );
        }
        Some(NarrowRerun {
            def: out,
            cut,
            binaries,
            flags,
        })
    }

    /// The members that added every failing test of `vr`, each with its tests, read from their
    /// diffs against `base` and the base's own files (`blame_author`); `None` unless every test
    /// has exactly one author, or when git could not say.
    fn blame_by_author(
        &self,
        vr: &crate::suites::OverRun,
        active: &[BatchTask],
        wt: &Path,
        base: &str,
    ) -> Option<BTreeMap<u64, Vec<crate::blame_author::Authored>>> {
        let mut diffs = vec![];
        for t in active {
            let range = format!("{base}...{}", t.head);
            let text =
                git::run(wt, &["diff", "-U0", "--no-color", "--no-ext-diff", &range]).ok()?;
            diffs.push(crate::blame_author::MemberDiff {
                id: t.id,
                files: crate::blame_author::parse_diff(&text),
                added: crate::blame_author::added_files(&text),
            });
        }
        let unreadable = std::cell::Cell::new(false);
        let base_defs = |name: &str| -> Vec<String> {
            let pattern = format!("fn {name}[[:space:]]*[(<]");
            match git::run(wt, &["grep", "-l", "-E", &pattern, base, "--", "*.rs"]) {
                Ok(out) => out
                    .lines()
                    .filter_map(|l| l.split_once(':').map(|(_, f)| f.to_string()))
                    .collect(),
                // "No match" is git grep's exit 1; any other failure is no answer.
                Err(e) if e.code == Some(1) && !e.timed_out => vec![],
                Err(_) => {
                    unreadable.set(true);
                    vec![]
                }
            }
        };
        let found = crate::blame_author::attribute(&vr.failing, &diffs, &base_defs);
        if unreadable.get() {
            return None;
        }
        found
    }

    /// The task a red points at, when the evidence singles one out (see `plan::rank_suspects`):
    /// the failing tests' files (found by their names in the assembled tree, or named in the
    /// failure text), the files the coverage map says they execute, and the words of the failure
    /// text, against what each task's diff touches and adds. `None` when nobody stands out.
    fn suspect_of(
        &self,
        vr: &crate::suites::OverRun,
        active: &[BatchTask],
        wt: &Path,
        base: &str,
    ) -> Option<u64> {
        if active.len() < 2 {
            return None;
        }
        let mut text = vr.notes.join("\n");
        let mut names: Vec<String> = vec![];
        for (suite, tests) in &vr.failing {
            for t in tests {
                text.push('\n');
                text.push_str(t);
                names.push(t.clone());
            }
            text.push('\n');
            text.push_str(suite);
        }
        let tokens = plan::failure_tokens(&text);
        let mut ev = plan::Evidence {
            tokens,
            ..Default::default()
        };
        // Paths the failure text prints.
        let known: BTreeSet<&String> = self.fps.values().flat_map(|f| f.files.iter()).collect();
        for w in text.split(|c: char| {
            c.is_whitespace()
                || matches!(
                    c,
                    '"' | '\'' | '(' | ')' | '<' | '>' | '[' | ']' | ',' | ';'
                )
        }) {
            let w = w.split(':').next().unwrap_or(w);
            if w.contains('.')
                && known
                    .iter()
                    .any(|k| k.ends_with(w) || w.ends_with(k.as_str()))
                && w.len() > 4
            {
                ev.test_files.insert(w.to_string());
            }
        }
        // The files that define the failing tests, by the last part of each name.
        for n in names.iter().take(20) {
            let short = n
                .rsplit([':', '.', '/', ' '])
                .find(|p| !p.is_empty())
                .unwrap_or(n);
            if short.len() < 5 {
                continue;
            }
            if let Ok(out) = git::run(wt, &["grep", "-l", "-F", "--", short]) {
                let files: Vec<&str> = out.lines().filter(|l| !l.is_empty()).collect();
                if files.len() <= 6 {
                    ev.test_files.extend(files.into_iter().map(String::from));
                }
            }
        }
        // The files the failing tests are measured to execute.
        if let Some(map) = crate::covmap::load_fresh(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_secs()),
        ) {
            ev.covered_files = covered_files_of(&map, &names);
        }
        let mut diffs = vec![];
        for t in active {
            let range = format!("{base}...{}", t.head);
            let added = git::run(wt, &["diff", "-U0", "--no-color", &range]).unwrap_or_default();
            let added: String = added
                .lines()
                .filter(|l| l.starts_with('+') && !l.starts_with("+++"))
                .map(|l| &l[1..])
                .collect::<Vec<_>>()
                .join("\n");
            diffs.push(plan::TaskDiff {
                id: t.id,
                files: self
                    .fps
                    .get(&t.id)
                    .map(|f| f.files.clone())
                    .unwrap_or_default(),
                added,
            });
        }
        let ranked = plan::rank_suspects(&ev, &diffs);
        let top = plan::top_suspect(&ranked);
        if let Some(id) = top {
            if let Some(diff) = diffs.iter().find(|d| d.id == id) {
                let reason = red_tests::rank_reason(&ev, diff);
                let candidates = vr
                    .failing
                    .keys()
                    .map(|suite| {
                        (
                            suite.clone(),
                            vec![mason_protocol::RedTestSuspect {
                                task: id,
                                reason: reason.clone(),
                            }],
                        )
                    })
                    .collect();
                let batch = self.batch_id.load(std::sync::atomic::Ordering::SeqCst);
                red_tests::suspects(&self.d.store, batch, &vr.failing, candidates);
            }
            self.say(&format!(
                "the failure points at #{id} (score {:.1}); trying it alone first",
                ranked.first().map_or(0.0, |r| r.1)
            ));
        }
        top
    }

    /// Can the subset `a` land ahead of the rest of the batch (#1396)? Nothing lands early where
    /// today's promotion would not: force and review modes, a freeze, a stopped tier owed after
    /// the merge, a yielding update; the tree is exactly the subset's tasks, none moved after
    /// testing, none skipped or immune, none waiting on a task left behind.
    #[allow(clippy::too_many_arguments)]
    fn early_ok(
        &self,
        def: &mason_definition::Definition,
        batch: &Batch,
        active: &[BatchTask],
        subset: &[u64],
        a: &Assembled,
        tested: &HashMap<u64, String>,
    ) -> bool {
        // Nothing lands early where today's promotion would not: force and review modes, a
        // freeze, a stopped tier owed after the merge, a yielding update.
        if self.kind == "force"
            || self.forced()
            || self.cfg.mode.uses_pr()
            || self.land_now()
            || !self
                .stopped
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_empty()
        {
            return false;
        }
        let p = self.project();
        if self
            .d
            .store
            .freezes()
            .ok()
            .is_none_or(|v| v.iter().any(|f| f.project == p.id))
        {
            return false;
        }
        let sub: Vec<BatchTask> = active
            .iter()
            .filter(|t| subset.contains(&t.id))
            .cloned()
            .collect();
        // The tree is exactly these tasks: none ejected, deferred, dropped or already in.
        if sub.len() != subset.len()
            || a.merged.len() != sub.len()
            || !a.ejected.is_empty()
            || !a.deferred.is_empty()
            || !a.unkept.is_empty()
            || !a.already.is_empty()
            || a.head.is_empty()
        {
            return false;
        }
        // Retried, canceled or moved after testing: as at promotion, not landed.
        if sub.iter().any(|t| self.left(t.id))
            || !mason_landing::batch::moved_after_testing(&sub, tested).is_empty()
        {
            return false;
        }
        // A batch of these tasks would get other tiers if their testing was skipped or waived:
        // the split ran the whole-batch kind, so those tasks wait for the ordinary landing.
        let test_step = def
            .steps
            .iter()
            .find(|s| s.kind == mason_definition::StepType::Test)
            .map_or("test", |s| s.name.as_str());
        // Not when every task of the batch is immune (the owner's fast track, 2026-12-14,
        // owner): the batch is verified by lint and the build floor alone, which is all a batch
        // of just the subset gets, so nothing is lost by landing it ahead. Batch #1559 (32
        // immune tasks) had five green sub-batches in 75 minutes and landed none of them.
        let all_immune = batch_all_immune(
            &active
                .iter()
                .map(|t| crate::suites::immune(&self.d, TaskId(t.id)).is_some())
                .collect::<Vec<_>>(),
        );
        if !all_immune
            && sub.iter().any(|t| {
                crate::suites::skip_for(&self.d, TaskId(t.id), "", test_step).is_some()
                    || crate::suites::immune(&self.d, TaskId(t.id)).is_some()
            })
        {
            return false;
        }
        // A task does not land ahead of a batch member it depends on.
        if let Ok(world) = self.d.world() {
            let outside: Vec<TaskId> = active
                .iter()
                .filter(|t| !subset.contains(&t.id))
                .map(|t| TaskId(t.id))
                .collect();
            if sub.iter().any(|t| {
                world
                    .tasks
                    .get(&TaskId(t.id))
                    .is_some_and(|w| w.blockers.iter().any(|b| outside.contains(b)))
            }) {
                return false;
            }
        }
        let suites = self.suites_for(def, batch, a);
        // An immune batch runs no suite: lint and the build floor are its verification.
        all_immune || !suites.is_empty() || self.cfg.mode.uses_candidate_ref()
    }

    /// Promote a subset of a red batch that passed its split (#1396). Only when the split run
    /// was the verification a batch of exactly these tasks would get (`verify`: lint, the suites
    /// their union selects, run whole, and the build floor, CI or candidate-ref gate), and
    /// nothing today's promotion checks has changed. What lands is the verified tree: the
    /// integration worktree is put on the commit that was verified and folded by `finish_with`
    /// if the base has moved since; the fold is checked with lint, the build and the split's red
    /// test(s) again (P4), and the suites it did not run are owed. `None`: nothing landed, and
    /// the tasks stay in the batch for the ordinary landing.
    #[allow(clippy::too_many_arguments)]
    fn land_early(
        &self,
        def: &mason_definition::Definition,
        batch: &Batch,
        lock: &crate::daemon::RepoLock,
        active: &[BatchTask],
        log_dir: &Path,
        batch_id: u64,
        rounds: usize,
        subset: &[u64],
        a: &Assembled,
        tested: &HashMap<u64, String>,
        // Runs the split's red test(s) again over the tree in the worktree (the prefix names the
        // run) and says whether they are red. Asked when the base moved under the half.
        red_again: Option<&dyn Fn(&str) -> bool>,
    ) -> Option<(String, String)> {
        if !self.early_ok(def, batch, active, subset, a, tested) {
            return None;
        }
        let suites = self.suites_for(def, batch, a);
        let all_immune = batch_all_immune(
            &active
                .iter()
                .map(|t| crate::suites::immune(&self.d, TaskId(t.id)).is_some())
                .collect::<Vec<_>>(),
        );
        let outside = self.cfg.mode.uses_candidate_ref();
        // The same boundary a whole batch passes: verified, nothing promoted yet.
        self.point("batch_verified");
        // Put the worktree on the verified commit, not on a fresh merge of the same tasks.
        {
            let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
            let wt = batch.int_wt;
            let _ = git::run(wt, &["merge", "--abort"]);
            if git::run(
                wt,
                &["checkout", "--force", "-B", batch.int_branch, &a.head],
            )
            .is_err()
                || git::run(wt, &["reset", "--hard", "--quiet", &a.head]).is_err()
            {
                return None;
            }
            let _ = git::run(wt, &["clean", "-fd", "--quiet"]);
        }
        let names = subset
            .iter()
            .map(|t| format!("#{t}"))
            .collect::<Vec<_>>()
            .join(", ");
        self.say(&format!(
            "batch #{batch_id} is red; {names} passed their sub-batch checks in the split: landing them now"
        ));
        let union_fp = Footprint {
            files: batch.union_diff(a).into_iter().collect(),
            suites: suites.iter().cloned().collect(),
            ..Default::default()
        };
        let impacts = |path: &str| -> Vec<String> {
            let paths = Some(vec![path.to_string()]);
            let impact = if path == mason_definition::definition_change::PATH {
                let head =
                    git::rev_parse(&self.project().path, &batch.base_ref()).unwrap_or_default();
                Impact::between(
                    &self.project().path,
                    paths,
                    &a.base_tip,
                    &head,
                    &self.d.caps_for(self.project()),
                )
            } else {
                Impact::paths(paths)
            };
            impact.names(&def.testing.impact, suites.clone())
        };
        let int_wt = batch.int_wt.to_path_buf();
        // The base moved since the half was verified: the same rule as at promotion, and the
        // red test(s) of the split run again on the folded tree (P4).
        let owed = std::cell::RefCell::new(BTreeSet::<String>::new());
        // What the page shows of this promote, as at promotion (#2658): reporting only.
        let mut chase = Chase {
            prev: a.base_tip.clone(),
            ..Default::default()
        };
        crate::batch_progress::set_promote(batch_id, chase_start(crate::daemon::now_ms()));
        let mut reverify = |moved: &[String]| -> bool {
            let tip = git::rev_parse(&self.project().path, &batch.base_ref()).unwrap_or_default();
            chase.note_move(
                &self.project().path,
                &tip,
                moved.iter().any(|f| union_fp.files.contains(f)),
                crate::daemon::now_ms(),
            );
            crate::batch_progress::set_promote(
                batch_id,
                chase.promote("re-checking", crate::daemon::now_ms()),
            );
            if self.forced() {
                // Red: the batch yields, nothing is landed unverified.
                self.yielded
                    .store(true, std::sync::atomic::Ordering::SeqCst);
                return false;
            }
            if !outside && !plan::needs_reverify(moved, &union_fp, &impacts) {
                return true;
            }
            let prefix = format!("b{batch_id}-r{rounds}-early-fold");
            if outside {
                return self
                    .verify(def, &suites, &int_wt, &a.base_tip, log_dir, &prefix)
                    .green;
            }
            let r = self.moved_checks(def, &int_wt, &a.base_tip, log_dir, &prefix);
            if !r.green {
                return false;
            }
            if let Some(again) = red_again {
                if again(&prefix) {
                    self.sub_notes
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .push(format!(
                            "sub-batch {names}: red on the red test(s) again after the base moved: not landed"
                        ));
                    return false;
                }
            }
            // An immune batch ran no suite; its tests:all debts say what is owed (as at promotion).
            if !all_immune {
                owed.borrow_mut().extend(suites.iter().cloned());
            }
            true
        };
        // The base the half is pushed onto, read just before the push (decision 1401).
        let onto = Mutex::new(String::new());
        let point = |s: &str| {
            if s == "batch_before_promote" {
                if let Ok(tip) = git::rev_parse(&self.project().path, &batch.base_ref()) {
                    *onto.lock().unwrap_or_else(|e| e.into_inner()) = tip;
                }
                let mut now = crate::batch_progress::promote_of(batch_id)
                    .unwrap_or_else(|| chase_start(crate::daemon::now_ms()));
                now.step = "pushing".into();
                now.at_ms = crate::daemon::now_ms();
                crate::batch_progress::set_promote(batch_id, now);
            }
            self.point(s)
        };
        let fin = self.over_network(|| {
            batch.finish_with(
                a,
                &|| Box::new(lock.lock().unwrap_or_else(|e| e.into_inner())),
                &mut reverify,
                &point,
            )
        });
        crate::batch_progress::clear_promote(batch_id);
        match fin {
            Ok(Ok(Finish::Promoted { commit, .. })) => {
                self.defer_stopped(subset);
                self.owe_moved(&owed.borrow(), subset, &format!("sub-batch {names}"));
                let onto = onto.lock().unwrap_or_else(|e| e.into_inner()).clone();
                Some((commit, onto))
            }
            _ => None,
        }
    }

    /// Act on what splitting found: send back the task or tasks that reproduce the red
    /// (with the output of the run that showed it) and keep the rest; or, for a base red,
    /// blame nobody. Returns the batch's closing note, or the reason nothing lands.
    fn settle_pin(
        &self,
        found: plan::Pin,
        runs: &[(Vec<u64>, Vec<String>)],
        parked: &mut Vec<Parked>,
        active: &mut Vec<BatchTask>,
        batch_id: u64,
        vr: &crate::suites::OverRun,
    ) -> Settled {
        // A base red is written only on a finished run of the failing suites on the base alone
        // that is red the way the batch is (`base_proof`); otherwise the red is the batch's.
        let mut not_base = String::new();
        let groups = match found {
            plan::Pin::Base => {
                let proof = base_proof(
                    &RedShape::of(vr),
                    &self.ev.probe_runs.lock().unwrap_or_else(|e| e.into_inner()),
                );
                match proof {
                    Ok(evidence) => {
                        return Settled::Base(format!(
                            "batch #{batch_id} is red in {} and every task in it reproduces the red alone: it is the base's own, nobody is blamed and nothing lands until it is fixed; evidence: {evidence}",
                            vr.failed.iter().cloned().collect::<Vec<_>>().join(", ")
                        ));
                    }
                    Err(why) => {
                        // The members whose own subset was red are the ones the red is on.
                        let batch = RedShape::of(vr);
                        let mut singles: Vec<Vec<u64>> = vec![];
                        for r in self.ev.probe_runs
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .iter()
                        {
                            if r.subset.len() == 1
                                && !r.green
                                && r.finished
                                && matches_batch_red(&batch, &r.red).is_ok()
                                && !singles.contains(&r.subset)
                            {
                                singles.push(r.subset.clone());
                            }
                        }
                        not_base = format!("not the base's, nothing frozen: {why}");
                        if singles.is_empty() {
                            return Settled::Inconclusive(format!(
                                "batch #{batch_id}: the search took the red for the base's, but {why}; the red is the batch's: not frozen, the ladder goes on"
                            ));
                        }
                        singles
                    }
                }
            }
            plan::Pin::Groups(g) => g,
        };
        let parked_before = parked.len();
        let red_in = vr.failed.iter().cloned().collect::<Vec<_>>().join(", ");
        let mut said = vec![];
        for g in &groups {
            let mut k = g.clone();
            k.sort_unstable();
            let out = runs
                .iter()
                .find(|(ids, _)| *ids == k)
                .map_or(&vr.notes, |(_, n)| n)
                .join("\n");
            let names = g
                .iter()
                .map(|t| format!("#{t}"))
                .collect::<Vec<_>>()
                .join(" and ");
            let with: Vec<u64> = if g.len() == 1 {
                self.interacts
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(&g[0])
                    .cloned()
                    .unwrap_or_default()
            } else {
                vec![]
            };
            let (reason, feedback) = if g.len() == 1 && !with.is_empty() {
                let landed = with
                    .iter()
                    .map(|t| format!("#{t}"))
                    .collect::<Vec<_>>()
                    .join(" and ");
                (
                    format!(
                        "red in batch #{batch_id} together with {landed}, which landed ahead of it: {red_in}"
                    ),
                    format!(
                        "Your change is green on {red_in} on its own, but makes it red together with {landed}, which passed the same checks in the batch (#{batch_id}) and landed first. Bring in the latest base branch and make your change work with what landed.\n{out}"
                    ),
                )
            } else if g.len() == 1 {
                (
                    format!("red in batch #{batch_id}: {red_in}"),
                    format!(
                        "Your change made {red_in} red on its own, when the batch (#{batch_id}) was split to find it.\n{out}"
                    ),
                )
            } else {
                (
                    format!("red in batch #{batch_id} together with {names}: {red_in}"),
                    format!(
                        "Your change makes {red_in} red together with {names} (batch #{batch_id}); no one of them does alone. Bring in the latest base branch and make them work together.\n{out}"
                    ),
                )
            };
            let jobs = self.ci_jobs_of(vr);
            for t in g.iter().filter(|t| !self.left(**t)) {
                self.leave_jobs(*t, &jobs);
                crate::batch_jobs::record_landing_red(&self.d, TaskId(*t), &vr.failed, &vr.failing);
                // Blamed alone: its next test step runs the red suites whole (decision 2502).
                if g.len() == 1 && with.is_empty() {
                    crate::blamed_whole::record(&self.d.task_dir(TaskId(*t)), &vr.failed, batch_id);
                }
                parked.push(Parked {
                    task: *t,
                    reason: reason.clone(),
                    feedback: self.with_ci_logs(*t, feedback.clone()),
                    conflict: false,
                });
            }
            said.push(if g.len() == 1 && !with.is_empty() {
                format!(
                    "{names} breaks it together with {}, which landed first",
                    with.iter()
                        .map(|t| format!("#{t}"))
                        .collect::<Vec<_>>()
                        .join(" and ")
                )
            } else if g.len() == 1 {
                format!("{names} reproduces it alone")
            } else {
                format!("{names} reproduce it only together")
            });
        }
        let just_parked: Vec<_> = parked[parked_before..].iter().map(|p| p.task).collect();
        if let Ok(Some(b)) = self.d.store.batch(batch_id) {
            red_tests::park_split(&self.d.store, batch_id, b.round, &groups, &just_parked);
        }
        let all: Vec<u64> = groups.iter().flatten().copied().collect();
        active.retain(|t| !all.contains(&t.id));
        // Only a search that landed a half early can come back with nobody (#1396).
        if said.is_empty() {
            return Settled::Parked(format!(
                "batch #{batch_id} was red in {red_in}; the red did not show again on the new base: the rest is verified again"
            ));
        }
        let guard = if not_base.is_empty() {
            String::new()
        } else {
            format!(" ({not_base})")
        };
        Settled::Parked(format!(
            "batch #{batch_id} was red in {red_in}; split to find it: {}; the rest went on{guard}",
            said.join("; ")
        ))
    }

    /// Give this batch's slot back before its post-land run (a solo landing's).
    fn release_slot(&self) {
        if let Some(r) = self.d.landing.lock().running.get_mut(&self.pid) {
            r.retain(|x| !Arc::ptr_eq(&x.link, &self.link));
        }
        self.d.landing.wake();
        self.d.poke();
    }

    /// The suites the post-land run of `range` runs and the debts it pays (#3132); see
    /// [`post_land_selection`].
    fn post_land_selection(
        &self,
        def: &mason_definition::Definition,
        range: &[(u64, String)],
    ) -> (Vec<String>, Vec<u64>) {
        post_land_selection(&self.d, self.project(), self.pid, &self.cfg, def, range)
    }

    /// Run `suites` on a checkout of `commit`; `None` when it could not be run at all.
    fn run_at(
        &self,
        def: &mason_definition::Definition,
        suites: &[String],
        commit: &str,
        log_dir: &Path,
        label: &str,
    ) -> Option<crate::suites::OverRun> {
        let pick = |_: &Path| Some((def.clone(), suites.to_vec()));
        self.run_checkout("postland", def, commit, log_dir, label, &pick)?
    }

    /// Run what `pick` chooses in a checkout of `commit` of its own (`<project>-<dir>`).
    /// `None`: it could not be run at all. `Some(None)`: `pick` found no suite to run.
    fn run_checkout(
        &self,
        dir: &str,
        def: &mason_definition::Definition,
        commit: &str,
        log_dir: &Path,
        label: &str,
        pick: &dyn Fn(&Path) -> Picked,
    ) -> Option<Option<crate::suites::OverRun>> {
        let d = &self.d;
        let p = self.project().clone();
        let wt = self.int_wt().with_file_name(format!("{}-{dir}", p.id));
        let lock = d.repo_lock(self.pid);
        {
            let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
            git::remove_worktree(&p.path, &wt);
            git::run(
                &p.path,
                &["worktree", "add", "--detach", &wt.to_string_lossy(), commit],
            )
            .ok()?;
        }
        let cleanup = || {
            let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
            git::remove_worktree(&p.path, &wt);
        };
        if let Err(e) = crate::jobs::setup_checkout(def, &wt) {
            tracing::warn!("post-land suites not run: {e}");
            cleanup();
            return None;
        }
        let Some((def, suites)) = pick(&wt) else {
            cleanup();
            return None;
        };
        let (def, suites) = (&def, suites.as_slice());
        if suites.is_empty() {
            cleanup();
            return Some(None);
        }
        let Ok((_lease, cover)) = self.hold_suites(def, suites, false) else {
            cleanup();
            return None;
        };
        let r = crate::suites::run_over(
            d,
            &p,
            def,
            suites,
            &wt,
            commit,
            log_dir,
            label,
            None,
            // `commit` is the tree under test: only a known-red test may excuse a red.
            false,
            &crate::suites::Members::default(),
            false,
            &cover,
            None,
        );
        cleanup();
        Some(Some(r))
    }

    /// The post-land run of a push landing did not make (#3172); see [`run_outside_post_land`].
    fn post_land_outside(
        &self,
        range: &[(u64, String)],
        def: &mason_definition::Definition,
        log_dir: &Path,
    ) -> Result<crate::outside_push::Ran, String> {
        let d = &self.d;
        let p = self.project().clone();
        let tip = range.last().ok_or("an empty range")?.1.clone();
        const NOT_RUN: &str = "the suites could not be run (no checkout)";
        let (suites, owed) = self.post_land_selection(def, range);
        let mut ran = crate::outside_push::Ran {
            project: p.id.clone(),
            tip: tip.clone(),
            suites: suites.clone(),
            green: true,
            unfinished: false,
            fixes: vec![],
        };
        if suites.is_empty() {
            return Ok(ran);
        }
        let label = |what: &str| format!("outside-{}{what}", tip.get(..10).unwrap_or(&tip));
        self.plan_step_suites(StepId::PostLand, &suites, |_| "post-land".into());
        let mut r = self
            .run_at(def, &suites, &tip, log_dir, &label(""))
            .ok_or(NOT_RUN)?;
        if let Some(why) = &r.network {
            tracing::warn!(tip = %tip, "outside-push suites gave no result: {why}");
            return Err(why.clone());
        }
        if r.green {
            lift_red_entries(d, &r);
            if !owed.is_empty() {
                crate::suites::request_settle(d);
            }
            return Ok(ran);
        }
        // A run that only ran out of time proves nothing: not red, nothing recorded or filed.
        if r.only_unfinished() {
            ran.green = false;
            ran.unfinished = true;
            tracing::info!(tip = %tip, "outside-push suites only ran out of time: not red");
            return Ok(ran);
        }
        // A red that does not come back is nobody's.
        if self.cfg.ladder.contains(&Rung::RerunFailed) {
            let again = self
                .run_at(def, &suites, &tip, log_dir, &label("-rerun"))
                .ok_or("the run was red and the rerun could not be run")?;
            if let Some(why) = &again.network {
                return Err(format!("the run was red and the rerun gave no result: {why}"));
            }
            if again.green {
                lift_red_entries(d, &again);
                if !owed.is_empty() {
                    crate::suites::request_settle(d);
                }
                return Ok(ran);
            }
            r = again;
        }
        if r.only_unfinished() {
            ran.green = false;
            ran.unfinished = true;
            return Ok(ran);
        }
        ran.green = false;
        ran.fixes = crate::outside_push::record_red(d, self.pid, &p.id, &tip, &r);
        Ok(ran)
    }

    /// The post-land run of `verify = "after"` landings (#1673). Landings that arrive while a
    /// run is going are folded into the next one. A red run holds admissions, runs the red
    /// ladder on the landed range (rerun, then bisect over the landings) and files one task for
    /// the culprit; a green run lifts the hold.
    fn post_land_after(
        &self,
        batch_id: u64,
        commit: &str,
        def: &mason_definition::Definition,
        log_dir: &Path,
    ) {
        // Kept until its run has finished, so a restart in between runs it again (#3012).
        let name = self.project().id.clone();
        let _ = self.d.store.add_postland_pending(&name, batch_id, commit);
        if !self.d.landing.postland_enter(self.pid, batch_id, commit) {
            return;
        }
        self.step(StepId::PostLand);
        self.post_land_loop(def, log_dir);
    }

    /// Run the waiting post-land landings, folded, until none are left. Every run is recorded
    /// with how it ended (#3878).
    fn post_land_loop(&self, def: &mason_definition::Definition, log_dir: &Path) {
        let name = self.project().id.clone();
        while let Some(range) = self.d.landing.postland_take(self.pid) {
            // A batch that was verified before it landed has only owed exit scripts to run.
            let verify = range.iter().any(|(b, _)| !self.verified_before_landing(*b));
            let ranged = verify.then(|| self.post_land_range(&range, def, log_dir));
            let owed = self.post_land_owed(&range, def, log_dir);
            let kind = if verify { "range" } else { "owed" };
            let end = match (ranged, owed) {
                (Some(a), Some(b)) => a.and(b),
                (Some(e), None) | (None, Some(e)) => e,
                (None, None) => PostLandEnd::Green("nothing left to run".into()),
            };
            // A restart cut the run: the landings stay owed one and the next daemon runs it.
            if self.d.is_shutting_down() && !matches!(end, PostLandEnd::Red(_)) {
                self.d.landing.postland_abandon(self.pid);
                return;
            }
            let batches: Vec<u64> = range.iter().map(|l| l.0).collect();
            let tip = range.last().map_or("", |l| l.1.as_str());
            record_post_land(&self.d, &name, &batches, tip, kind, &end, now_ms());
            for (b, _) in &range {
                let _ = self.d.store.done_postland_pending(&name, *b);
            }
        }
    }

    fn post_land_range(
        &self,
        range: &[(u64, String)],
        def: &mason_definition::Definition,
        log_dir: &Path,
    ) -> PostLandEnd {
        let d = &self.d;
        let p = self.project().clone();
        let (last_batch, tip) = range.last().cloned().expect("a range has a landing");
        let (suites, owed) = self.post_land_selection(def, range);
        let label = |what: &str| format!("b{last_batch}-post{what}");
        let lift = || {
            if d.landing.lift_post_land_hold(self.pid) {
                tracing::info!(project = %p.id, "post-land run green: admissions resume");
            }
            let _ = d.store.clear_postland_hold(&p.id);
            d.landing.wake();
            d.poke();
        };
        if suites.is_empty() {
            lift();
            return PostLandEnd::Green("no suite to run".into());
        }
        self.plan_step_suites(StepId::PostLand, &suites, |_| "post-land".into());
        let Some(mut r) = self.run_at(def, &suites, &tip, log_dir, &label("")) else {
            return PostLandEnd::NoResult("the suites could not be run (no checkout)".into());
        };
        if let Some(why) = &r.network {
            tracing::warn!(batch = last_batch, "post-land suites gave no result: {why}");
            return PostLandEnd::NoResult(why.clone());
        }
        self.owe_cut_after_landing(&r);
        if r.green {
            lift_red_entries(d, &r);
            lift();
            // The greens are recorded for the tip: the debts of the range close on them (#3132).
            if !owed.is_empty() {
                crate::suites::request_settle(d);
            }
            let results: Vec<crate::suites::RunSuite> = suites
                .iter()
                .map(|s| crate::suites::RunSuite {
                    suite: s.clone(),
                    failing: vec![],
                    green: true,
                })
                .collect();
            crate::suites::settle_by_run(
                d,
                &p.id,
                &format!("post-land run b{last_batch}"),
                &tip,
                &results,
            );
            return PostLandEnd::Green(String::new());
        }
        let ladder = &self.cfg.ladder;
        // Rung 1: a red that does not come back is not the landing's. A red in which nothing
        // ran and failed is run once again whatever the ladder says (#3552).
        if ladder.contains(&Rung::RerunFailed) || post_land_red(&r).is_empty() {
            let no_result = match self.run_at(def, &suites, &tip, log_dir, &label("-rerun")) {
                Some(again) if again.green => {
                    tracing::info!(batch = last_batch, "post-land red did not come back");
                    lift_red_entries(d, &again);
                    lift();
                    return PostLandEnd::Green("a red did not come back on the rerun".into());
                }
                Some(again) => match again.network.clone() {
                    Some(why) => Some(why),
                    None => {
                        r = again;
                        None
                    }
                },
                None => Some("the rerun could not be run".to_string()),
            };
            if let Some(why) = no_result {
                // A rerun that says nothing excuses nothing: a test that ran and failed stays
                // red (#3878).
                if post_land_red(&r).is_empty() {
                    return PostLandEnd::NoResult(why);
                }
                tracing::warn!(batch = last_batch, "post-land rerun gave no result: {why}");
            }
        }
        // A suite red only on known-red ledger tests still pays the debts of the range (#3348).
        {
            let results: Vec<crate::suites::RunSuite> = suites
                .iter()
                .map(|s| {
                    let timed_out = r.timed_out.contains(s);
                    crate::suites::RunSuite {
                        suite: s.clone(),
                        failing: if timed_out {
                            vec![]
                        } else {
                            r.failing.get(s).cloned().unwrap_or_default()
                        },
                        green: !r.failed.contains(s),
                    }
                })
                .collect();
            crate::suites::settle_by_run(
                d,
                &p.id,
                &format!("post-land run b{last_batch}"),
                &tip,
                &results,
            );
        }
        // Only what ran and failed is red (#3388, #3552): otherwise the run is unfinished, with
        // no hold, no task and no bisect. Its scripts continue on the next post-land run, or
        // stay owed as debts.
        let real_red = post_land_red(&r);
        if real_red.is_empty() {
            let left = r.failed.iter().cloned().collect::<Vec<_>>().join(", ");
            tracing::info!(
                batch = last_batch,
                "post-land run unfinished ({left}): no test ran and failed, no hold"
            );
            let _ = d
                .store
                .append_batch_note(last_batch, &format!("post-land unfinished: {left}"));
            return PostLandEnd::Unfinished(format!(
                "{left}: no test ran and failed; what did not run stays owed"
            ));
        }
        self.post_land_hold_red(range, def, &suites, log_dir, &r, &real_red, false)
    }

    /// Did batch `batch` land with its tiers run (so only its owed exit scripts are left)?
    fn verified_before_landing(&self, batch: u64) -> bool {
        let name = &self.project().id;
        self.d
            .store
            .batches(Some(name), 500)
            .ok()
            .and_then(|rows| rows.into_iter().find(|b| b.id == batch))
            .is_some_and(|b| !b.note.starts_with(LANDED_ALONE) && b.note.contains(EXIT_OWED))
    }

    /// Owe the exit scripts a post-land run of `r` was cut before running.
    fn owe_cut_after_landing(&self, r: &crate::suites::OverRun) {
        let Some(exit) = self.cfg.exit_suites() else {
            return;
        };
        let cut: Vec<String> = exit
            .iter()
            .filter_map(|s| r.failing.get(s))
            .flat_map(|f| crate::exitcov::not_run_ids(f))
            .map(|id| format!("scripts/exit/{id}.sh"))
            .collect();
        crate::exitcov::update_owed_scripts(
            &self.d.cfg.landing_dir(),
            &self.project().id,
            &cut,
            &[],
        );
    }

    /// Run the owed exit scripts (#3553) on the newest landing of `range`, oldest first. What runs
    /// to an end is owed no more; what is cut stays for the next post-land run. Only a script that
    /// ran and failed, again when run alone, is a red. A green here lifts no hold and pays no
    /// debt: it covers these scripts only.
    fn post_land_owed(
        &self,
        range: &[(u64, String)],
        def: &mason_definition::Definition,
        log_dir: &Path,
    ) -> Option<PostLandEnd> {
        let d = &self.d;
        let p = self.project().clone();
        let dir = d.cfg.landing_dir();
        let (last_batch, tip) = range.last().cloned()?;
        let suites: Vec<String> = self
            .cfg
            .exit_suites()
            .unwrap_or_default()
            .iter()
            .filter(|s| {
                def.testing
                    .suite(s)
                    .is_some_and(crate::suites::is_exit_runner)
            })
            .cloned()
            .collect();
        let owed = crate::exitcov::owed_scripts(&dir, &p.id);
        if suites.is_empty() || owed.is_empty() {
            return None;
        }
        // A script that is gone from the base is owed no more.
        let Ok(there) = git::run(
            &p.path,
            &["ls-tree", "-r", "--name-only", &tip, "--", "scripts/exit"],
        ) else {
            return Some(PostLandEnd::NoResult(
                "the owed exit scripts could not be listed on the base".into(),
            ));
        };
        let there: HashSet<&str> = there.lines().collect();
        let (owed, gone): (Vec<String>, Vec<String>) =
            owed.into_iter().partition(|s| there.contains(s.as_str()));
        crate::exitcov::update_owed_scripts(&dir, &p.id, &[], &gone);
        if owed.is_empty() {
            return None;
        }
        let narrowed = |list: &[String]| {
            let mut out = def.clone();
            for s in out.testing.suites.iter_mut() {
                if suites.contains(&s.name) {
                    if let Ok((n, _)) = crate::suites::narrow_exit_for_landing(s, list) {
                        *s = n;
                    }
                }
            }
            out
        };
        let all = narrowed(&owed);
        self.plan_step_suites(StepId::PostLand, &suites, |_| "post-land".into());
        let label = |what: &str| format!("b{last_batch}-post-exit{what}");
        let Some(r) = self.run_at(&all, &suites, &tip, log_dir, &label("")) else {
            return Some(PostLandEnd::NoResult(
                "the owed exit scripts could not be run (no checkout)".into(),
            ));
        };
        if let Some(why) = &r.network {
            tracing::warn!(batch = last_batch, "owed exit scripts gave no result: {why}");
            return Some(PostLandEnd::NoResult(why.clone()));
        }
        // A suite red naming nothing (killed, or not built) says nothing about any script.
        if r.failed
            .iter()
            .all(|s| r.failing.get(s).is_some_and(|f| !f.is_empty()))
        {
            let cut: BTreeSet<String> = r
                .failing
                .values()
                .flat_map(|f| crate::exitcov::not_run_ids(f))
                .collect();
            let done: Vec<String> = owed
                .iter()
                .filter(|s| !cut.contains(crate::exitcov::script_id(s)))
                .cloned()
                .collect();
            crate::exitcov::update_owed_scripts(&dir, &p.id, &[], &done);
        }
        if r.green {
            lift_red_entries(d, &r);
            return Some(PostLandEnd::Green(String::new()));
        }
        let unfinished = || {
            Some(PostLandEnd::Unfinished(
                "no owed exit script ran and failed; what did not run stays owed".into(),
            ))
        };
        if post_land_red(&r).is_empty() {
            return unfinished();
        }
        let failed: BTreeSet<&str> = r
            .failing
            .values()
            .flatten()
            .filter(|n| crate::exhausted::ran(n))
            .filter_map(|n| n.split_whitespace().next())
            .collect();
        let red: Vec<String> = owed
            .iter()
            .filter(|s| failed.contains(crate::exitcov::script_id(s)))
            .cloned()
            .collect();
        let only = if red.is_empty() {
            all
        } else {
            narrowed(&red)
        };
        let r = if self.cfg.ladder.contains(&Rung::RerunFailed) {
            match self.run_at(&only, &suites, &tip, log_dir, &label("-rerun")) {
                Some(again) if again.network.is_none() => again,
                again => {
                    crate::exitcov::update_owed_scripts(&dir, &p.id, &red, &[]);
                    let why = again
                        .and_then(|a| a.network)
                        .unwrap_or_else(|| "it could not be run".into());
                    return Some(PostLandEnd::NoResult(format!(
                        "owed exit scripts {} went red and the rerun gave no result, so they \
                         stay owed: {why}",
                        red.join(", ")
                    )));
                }
            }
        } else {
            r
        };
        let real_red = post_land_red(&r);
        if r.green {
            lift_red_entries(d, &r);
            Some(PostLandEnd::Green(
                "a red did not come back on the rerun".into(),
            ))
        } else if real_red.is_empty() {
            crate::exitcov::update_owed_scripts(&dir, &p.id, &red, &[]);
            unfinished()
        } else {
            Some(self.post_land_hold_red(range, &only, &suites, log_dir, &r, &real_red, true))
        }
    }

    /// A post-land run of `range` is red (`real_red`) and stayed so: find the landing, back it
    /// out or file the fix task, and hold admissions. `owed`: the run was of the owed exit
    /// scripts of landings that were verified before they landed.
    #[allow(clippy::too_many_arguments)]
    fn post_land_hold_red(
        &self,
        range: &[(u64, String)],
        def: &mason_definition::Definition,
        suites: &[String],
        log_dir: &Path,
        r: &crate::suites::OverRun,
        real_red: &std::collections::BTreeSet<String>,
        owed: bool,
    ) -> PostLandEnd {
        let d = &self.d;
        let p = self.project().clone();
        let ladder = &self.cfg.ladder;
        let (last_batch, tip) = range.last().cloned().expect("a range has a landing");
        let label = |what: &str| {
            let part = if owed { "post-exit" } else { "post" };
            format!("b{last_batch}-{part}{what}")
        };
        let lift = || {
            if d.landing.lift_post_land_hold(self.pid) {
                tracing::info!(project = %p.id, "post-land run green: admissions resume");
            }
            let _ = d.store.clear_postland_hold(&p.id);
            d.landing.wake();
            d.poke();
        };
        // Rung 3: several landings were folded into the run; find the first red one.
        let mut culprit = range.len() - 1;
        let mut pinned = range.len() == 1;
        let mut unbisected = false;
        if range.len() > 1 && ladder.contains(&Rung::Bisect) {
            pinned = true;
            let (mut lo, mut hi) = (0, range.len() - 1);
            while lo < hi {
                let mid = (lo + hi) / 2;
                let at = self.run_at(
                    def,
                    suites,
                    &range[mid].1,
                    log_dir,
                    &label(&format!("-bisect{mid}")),
                );
                // No result: hold all the same, naming the newest landing still suspected, and
                // back nothing out (#3878).
                let Some(at) = at.filter(|a| a.network.is_none()) else {
                    pinned = false;
                    unbisected = true;
                    break;
                };
                if at.green {
                    lo = mid + 1;
                } else {
                    hi = mid;
                }
            }
            culprit = if unbisected { hi } else { lo };
        }
        let (cb, cc) = range[culprit].clone();
        let failed = real_red.iter().cloned().collect::<Vec<_>>().join(", ");
        let names = if failed.is_empty() {
            "the post-land suites".to_string()
        } else {
            failed
        };
        let globs: Vec<String> = def
            .testing
            .suites
            .iter()
            .filter(|s| real_red.contains(&s.name))
            .flat_map(|s| s.ci_jobs.iter().cloned())
            .collect();
        let ci_less: Vec<String> = def
            .testing
            .suites
            .iter()
            .filter(|s| real_red.contains(&s.name) && s.ci_jobs.is_empty())
            .map(|s| s.name.clone())
            .collect();
        let reason = crate::base_red_lift::with_trailer_suites(
            &if owed {
                format!("after batch #{cb} landed, {names} went red on the base in the owed exit scripts")
            } else {
                format!("after batch #{cb} landed alone, {names} went red on the base")
            },
            &tip,
            &globs,
            &ci_less,
        );
        // Record it on the batch, for `mason report`.
        let _ = d
            .store
            .append_batch_note(cb, &format!("{POST_LAND_RED}: {names}"));
        // The evidence is strong: back the landing out instead of filing a task (#3027).
        if pinned
            && self.cfg.post_land_revert
            && self.post_land_revert(def, suites, log_dir, (cb, &cc), &names, r)
        {
            lift();
            return PostLandEnd::Red(format!("{names}: batch #{cb} reverted"));
        }
        // One task per hold: while the one filed is open, a further red files nothing.
        let held = d.landing.post_land_hold(self.pid);
        let open = held.as_ref().and_then(|h| h.fix).is_some_and(|id| {
            d.world()
                .ok()
                .and_then(|w| w.tasks.get(&TaskId(id)).map(|t| task_is_open(t.state)))
                .unwrap_or(false)
        });
        let mut fix = held.and_then(|h| h.fix).filter(|_| open);
        // One task per red: an open one for these suites at this tip is the fix.
        let sig = crate::redfix::signature(&names, &tip);
        if fix.is_none() {
            fix = d.world().ok().and_then(|w| {
                crate::redfix::open_task(w.tasks.values(), self.pid, &sig).map(|t| t.id.0)
            });
        }
        if fix.is_none() {
            let landed = d
                .store
                .batches(Some(&p.id), 500)
                .ok()
                .and_then(|rows| rows.into_iter().find(|b| b.id == cb))
                .map(|b| b.landed)
                .unwrap_or_default();
            let verified = if owed {
                "The landing left these exit scripts to run after it."
            } else {
                "The landing was verified only by lint and a build before the push \
                 (`verify = \"after\"`)."
            };
            let body =
                format!(
                "{reason}.\n\n{verified} Fix the base, or revert the landing:\n\
                 `git revert -m 1 {cc}`\n\nTasks landed: {landed}\nLandings in the run: {}\n\n{}\n\n{}\n",
                range.iter().map(|(b, _)| format!("#{b}")).collect::<Vec<_>>().join(", "),
                r.notes.join("\n"),
                crate::redfix::mark_line(&sig)
            );
            fix = d
                .emit(EventKind::TaskFiled {
                    project: self.pid,
                    title: format!("Fix or revert: {names} red after batch #{cb} landed alone"),
                    body,
                    priority: Priority::Urgent,
                    trust: TrustSource::Owner,
                    explored: false,
                    proposed: false,
                    blockers: vec![],
                    not_before: None,
                })
                .ok()
                .and_then(|a| {
                    a.effects.iter().find_map(|e| match e {
                        Effect::TaskCreated { task } => Some(task.0),
                        _ => None,
                    })
                });
        }
        // The red is on the base at this tip: later batches and checks see it as red on develop
        // (the known-red record) instead of blaming their own members (#3012).
        let now = now_ms();
        for s in real_red {
            if r.timed_out.contains(s) {
                continue;
            }
            let mut tests: Vec<String> = r.failing.get(s).cloned().unwrap_or_default();
            // A script that was cut is no red test.
            tests.retain(|t| crate::exhausted::ran(t));
            let tests = if tests.is_empty() {
                vec!["build".to_string()]
            } else {
                tests
            };
            for t in tests {
                let _ = d.store.ledger_seen_red(s, &t, "base", &tip, now);
                if let Some(f) = fix {
                    let _ = d.store.ledger_set_fix(s, &t, f);
                }
            }
        }
        let _ = d.store.put_postland_hold(&p.id, &reason, fix);
        d.landing
            .lock()
            .postland_holds
            .insert(self.pid, PostLandHold { reason, fix });
        d.landing.wake();
        d.poke();
        let mut led = match fix {
            Some(f) => format!("{names}: admissions held, fix task #{f}"),
            None => format!("{names}: admissions held, no fix task could be filed"),
        };
        if unbisected {
            led.push_str("; the bisect gave no result, so the newest suspect is named");
        }
        PostLandEnd::Red(led)
    }

    /// `[on_red] post_land_revert` (#3027): the post-land bisect pinned landing `cb` (commit
    /// `cc`). When the red reproduces on `cc` once more and `cc`'s parent is green, put a
    /// `git revert` of it on the base, run it through the lint tier and the build floor, push it
    /// as a batch of one, send the task back to development with the failing log, and lift the
    /// hold (closing the "Fix or revert" task if one was filed). `false` in every other case: the
    /// caller files "Fix or revert" as before. A fix task for a known red, and a revert, are
    /// never reverted.
    fn post_land_revert(
        &self,
        def: &mason_definition::Definition,
        suites: &[String],
        log_dir: &Path,
        (cb, cc): (u64, &str),
        names: &str,
        r: &crate::suites::OverRun,
    ) -> bool {
        let d = &self.d;
        let p = self.project().clone();
        let no = |why: &str| {
            tracing::info!(project = %p.id, batch = cb, "post-land red not reverted: {why}");
            false
        };
        if self.cfg.mode.uses_pr() {
            return no("the project lands by pull request");
        }
        let Some(row) = d
            .store
            .batches(Some(&p.id), 500)
            .ok()
            .and_then(|rows| rows.into_iter().find(|b| b.id == cb))
        else {
            return no("the landing has no batch record");
        };
        if row.note.starts_with(POST_LAND_REVERT) {
            return no("the landing is itself a revert");
        }
        let tasks: Vec<u64> = row
            .landed
            .split(',')
            .filter_map(|t| t.trim().parse().ok())
            .collect();
        let [task] = tasks[..] else {
            return no("the landing is not one task's");
        };
        // A fix task for a known red, or for this very hold, is never backed out.
        let held_fix = d.landing.post_land_hold(self.pid).and_then(|h| h.fix);
        let is_fix = held_fix == Some(task)
            || freeze_fix_of(&d.store, &p.id) == Some(task)
            || d.store
                .ledger()
                .map(|rows| rows.iter().any(|e| e.fix_task == Some(task)))
                .unwrap_or(false)
            || d.world().ok().is_some_and(|w| {
                w.tasks
                    .get(&TaskId(task))
                    .is_some_and(|t| t.title.starts_with("Fix "))
            });
        if is_fix {
            return no("the landing is a fix task");
        }
        // The red reproduces on the landing's own commit once more, and not on its parent.
        match self.run_at(def, suites, cc, log_dir, &format!("b{cb}-postconfirm")) {
            Some(again) if again.network.is_none() && !again.green => {}
            _ => return no("the red did not reproduce on the landing's commit"),
        }
        let lock = d.repo_lock(self.pid);
        let (parent, merge) = {
            let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
            let line = git::run(&p.path, &["rev-list", "--parents", "-n", "1", cc])
                .unwrap_or_default();
            let ids: Vec<&str> = line.split_whitespace().collect();
            (ids.get(1).map(|s| s.to_string()), ids.len() > 2)
        };
        let Some(parent) = parent else {
            return no("the landing has no parent");
        };
        match self.run_at(def, suites, &parent, log_dir, &format!("b{cb}-postparent")) {
            Some(at) if at.network.is_none() && at.green => {}
            _ => return no("the landing's parent is not green"),
        }
        // The revert, on the base as it is now.
        let remote = if self.cfg.mode.local_only() {
            None
        } else {
            p.remote.as_deref()
        };
        let base_ref = remote.map_or_else(|| p.base.clone(), |r| format!("{r}/{}", p.base));
        let wt = d
            .cfg
            .landing_dir()
            .join(format!("{}-postland-revert", p.id));
        let drop_wt = || {
            let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
            git::remove_worktree(&p.path, &wt);
        };
        let message = format!(
            "Revert batch #{cb} (task #{task})\n\n{names} went red on {} after it landed.",
            p.base
        );
        let made: Result<(String, String), String> = {
            let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
            (|| {
                if let Some(rm) = remote {
                    git::run(&p.path, &["fetch", "--prune", rm]).map_err(|e| e.to_string())?;
                }
                let tip = git::rev_parse(&p.path, &base_ref).map_err(|e| e.to_string())?;
                if !git::is_ancestor(&p.path, cc, &tip) {
                    return Err(format!("{} no longer holds the landing", p.base));
                }
                git::remove_worktree(&p.path, &wt);
                git::run(
                    &p.path,
                    &["worktree", "add", "--detach", &wt.to_string_lossy(), &tip],
                )
                .map_err(|e| e.to_string())?;
                let mut args = vec!["revert", "--no-commit"];
                if merge {
                    args.extend(["-m", "1"]);
                }
                args.push(cc);
                if let Err(e) = git::run(&wt, &args) {
                    let _ = git::run(&wt, &["revert", "--abort"]);
                    return Err(format!("the revert does not apply to {}: {e}", p.base));
                }
                git::run(&wt, &["commit", "--allow-empty", "-m", &message])
                    .map_err(|e| e.to_string())?;
                let commit = git::rev_parse(&wt, "HEAD").map_err(|e| e.to_string())?;
                Ok((tip, commit))
            })()
        };
        let (tip, commit) = match made {
            Ok(x) => x,
            Err(why) => {
                drop_wt();
                return no(&why);
            }
        };
        if let Err(e) = crate::jobs::setup_checkout(def, &wt) {
            drop_wt();
            return no(&format!("the revert's checkout could not be set up: {e}"));
        }
        let prefix = format!("b{cb}-revert");
        let lint = self.lint_checks(def, &wt, log_dir, &prefix);
        if !lint.green {
            drop_wt();
            return no("the revert is not green on the lint tier");
        }
        let floor = self.build_floor(def, &wt, &tip, log_dir, &prefix);
        if !floor.green {
            drop_wt();
            return no("the revert is not green on the build floor");
        }
        let pushed = mason_landing::promote::promote(
            &p.path,
            &wt,
            remote,
            &p.base,
            &base_ref,
            &commit,
            &d.cfg.network_backoff,
        );
        drop_wt();
        if let Err(e) = pushed {
            return no(&format!("the revert could not be pushed: {e:?}"));
        }
        // A batch of one, for `mason report`.
        let note = format!("{POST_LAND_REVERT} #{cb}: {names} red after landing");
        if let Ok(id) = d.store.add_batch(&p.id, "", now_ms()) {
            let _ = d
                .store
                .set_batch(id, "landed", "", "", &note, &commit, true, now_ms());
        }
        tracing::warn!(project = %p.id, batch = cb, revert = %commit, "post-land red reverted: {names}");
        // The task goes back to development, its branch restarted at the revert with its change
        // applied again.
        let applied = {
            let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
            let branch = p.branch(task);
            git::remove_worktree(&p.path, &p.worktree(&d.cfg, task));
            git::run(&p.path, &["branch", "-f", &branch, &commit])
                .map_err(|e| e.to_string())
                .and_then(|_| {
                    git::remove_worktree(&p.path, &wt);
                    git::run(&p.path, &["worktree", "add", &wt.to_string_lossy(), &branch])
                        .map_err(|e| e.to_string())
                })
                .and_then(|_| {
                    let mut args = vec!["cherry-pick"];
                    if merge {
                        args.extend(["-m", "1"]);
                    }
                    args.push(cc);
                    let picked = git::run(&wt, &args);
                    if picked.is_err() {
                        let _ = git::run(&wt, &["cherry-pick", "--abort"]);
                    }
                    picked.map(|_| ()).map_err(|e| format!("it does not apply: {e}"))
                })
        };
        drop_wt();
        let _ = d.store.clear_task_step_green(task);
        let _ = d.store.clear_landing_flag(task);
        let branch_text = match applied {
            Ok(()) => "Your branch starts at the revert, with your change applied again. Fix it there.".to_string(),
            Err(why) => format!(
                "Your branch starts at the revert, without your change ({why}). Bring it back from {cc} and fix it."
            ),
        };
        let reason = format!("reverted from {}: {names} red after landing", p.base);
        let feedback = format!(
            "Your change landed in batch #{cb} and {names} went red on the base after it \
             (it reproduced there twice and is green on its parent), so it was reverted in \
             {commit}.\n\n{branch_text}\n\n{}",
            r.notes.join("\n")
        );
        crate::jobs::reopen(d, TaskId(task), &reason, &feedback);
        // A "Fix or revert" task filed for this hold is not needed any more.
        if let Some(fix) = held_fix {
            let open = d
                .world()
                .ok()
                .and_then(|w| w.tasks.get(&TaskId(fix)).map(|t| task_is_open(t.state)))
                .unwrap_or(false);
            if open {
                let _ = d.emit(EventKind::Canceled {
                    task: TaskId(fix),
                    delete_branch: true,
                });
            }
        }
        true
    }

    /// The post-land tier: suites on the base after it moved. Red freezes
    /// landing (only a fix passes) and files a top-priority fix task.
    fn post_land(
        &self,
        batch_id: u64,
        commit: &str,
        def: &mason_definition::Definition,
        log_dir: &Path,
    ) -> Option<PostLandEnd> {
        let d = &self.d;
        let p = self.project().clone();
        let tier = self.cfg.post_land().cloned()?;
        if tier.suites.is_empty() {
            return None;
        }
        let not_run = |why: String| Some(PostLandEnd::NoResult(why));
        self.step(StepId::PostLand);
        self.plan_step_suites(StepId::PostLand, &tier.suites, |_| "post-land".into());
        let wt = self
            .int_wt()
            .with_file_name(format!("{}-post{}", p.id, self.slot));
        let lock = d.repo_lock(self.pid);
        {
            let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
            git::remove_worktree(&p.path, &wt);
            if git::run(
                &p.path,
                &["worktree", "add", "--detach", &wt.to_string_lossy(), commit],
            )
            .is_err()
            {
                return not_run("the suites could not be run (no checkout)".into());
            }
        }
        if let Err(e) = crate::jobs::setup_checkout(def, &wt) {
            tracing::warn!(batch = batch_id, "post-land suites not run: {e}");
            let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
            git::remove_worktree(&p.path, &wt);
            return not_run(format!("the checkout could not be set up: {e}"));
        }
        // Held like any suite run; the batch's tasks have left landing by now, so
        // there is nothing to stop waiting for.
        let (_lease, cover) = match self.hold_suites(def, &tier.suites, false) {
            Ok(l) => l,
            Err(_) => {
                let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
                git::remove_worktree(&p.path, &wt);
                return not_run("the suites were stopped before they had a slot".into());
            }
        };
        let r = crate::suites::run_over(
            d,
            &p,
            def,
            &tier.suites,
            &wt,
            commit,
            log_dir,
            &format!("b{batch_id}-post"),
            None,
            // `commit` is the tree under test: only a known-red test may excuse a red.
            false,
            &crate::suites::Members::default(),
            false,
            &cover,
            None,
        );
        {
            let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
            git::remove_worktree(&p.path, &wt);
        }
        let frozen = d
            .store
            .freezes()
            .ok()
            .and_then(|v| v.into_iter().find(|f| f.project == p.id));
        let failed = r.failed.iter().cloned().collect::<Vec<_>>().join(", ");
        let end = if let Some(why) = &r.network {
            // Nothing was proven about the base either way: the freeze stays as it is.
            tracing::warn!(batch = batch_id, "post-land suites gave no result: {why}");
            PostLandEnd::NoResult(why.clone())
        } else if r.green {
            if frozen.is_some() {
                let _ = d.store.clear_freeze(&p.id);
            }
            PostLandEnd::Green(String::new())
        } else if tier.on_red.as_deref() == Some("freeze") && frozen.is_none() {
            let reason = format!("after batch #{batch_id} landed, {failed} went red on the base");
            let sig = crate::redfix::signature(&failed, commit);
            let open_fix = d.world().ok().and_then(|w| {
                crate::redfix::open_task(w.tasks.values(), self.pid, &sig).map(|t| t.id.0)
            });
            let fix = open_fix.or_else(|| {
                d.emit(EventKind::TaskFiled {
                    project: self.pid,
                    title: format!("Fix the base: {failed} red after batch #{batch_id}"),
                    body: format!(
                        "{reason}.\n\n{}\n\n{}\n",
                        r.notes.join("\n"),
                        crate::redfix::mark_line(&sig)
                    ),
                    priority: Priority::Urgent,
                    trust: TrustSource::Owner,
                    explored: false,
                    proposed: false,
                    blockers: vec![],
                    not_before: None,
                })
                .ok()
                .and_then(|a| {
                    a.effects.iter().find_map(|e| match e {
                        Effect::TaskCreated { task } => Some(task.0),
                        _ => None,
                    })
                })
            });
            let _ = d.store.set_freeze(&p.id, &reason, fix, now_ms());
            PostLandEnd::Red(match fix {
                Some(f) => format!("{failed}: landing frozen, fix task #{f}"),
                None => format!("{failed}: landing frozen, no fix task could be filed"),
            })
        } else if frozen.is_some() {
            PostLandEnd::Red(format!("{failed}: landing is already frozen"))
        } else {
            PostLandEnd::Red(format!("{failed}: the tier freezes nothing on red"))
        };
        d.landing.wake();
        d.poke();
        Some(end)
    }
}

/// How long after a revert check that proved nothing (no network, a run cut off, a base that
/// moved) the batch is looked at again.
const REVERT_RETRY: Duration = Duration::from_secs(600);

/// Prove that a suspect batch turned the base red, and revert it or log that it would be
/// (decision 1401). Runs on a thread of its own: the suites take as long as a batch's.
pub(crate) fn check_revert(d: &Arc<Daemon>, pid: ProjectId, c: Suspect, facts: Facts) {
    let (batch, dry_run) = (c.batch, facts.dry_run);
    if !d.landing.claim_revert_check(pid, batch, dry_run) {
        return;
    }
    let d2 = d.clone();
    let spawned = std::thread::Builder::new()
        .name(format!("revert-b{batch}"))
        .spawn(move || {
            let _caller = mason_adapter_api::github_budget::as_caller("landing");
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                revert_check(&d2, pid, &c, facts)
            }));
            let retry = match r {
                Ok(Ok(())) => false,
                Ok(Err(why)) => {
                    tracing::warn!(batch, "the revert check proved nothing yet: {why}");
                    true
                }
                Err(p) => {
                    crate::bg::report(&d2, &format!("revert check of batch {batch}"), p.as_ref());
                    true
                }
            };
            d2.landing.end_revert_check(pid, batch, dry_run, retry);
            d2.poke();
        });
    if spawned.is_err() {
        d.landing.end_revert_check(pid, batch, dry_run, true);
    }
}

/// The suites that say they cover one of the red jobs (`ci_jobs`).
fn covering_suites(def: &mason_definition::Definition, jobs: &[String]) -> Vec<String> {
    def.testing
        .suites
        .iter()
        .filter(|s| {
            jobs.iter().any(|key| {
                let job = key.split_once('/').map_or(key.as_str(), |x| x.1);
                s.ci_jobs.iter().any(|pat| crate::protect::glob(pat, job))
            })
        })
        .map(|s| s.name.clone())
        .collect()
}

/// Whether a run shows the red of the base: it failed, and where both it and the base's CI
/// named what failed, they share a name.
fn same_red(run: &crate::suites::OverRun, signatures: &[String]) -> bool {
    let failing: Vec<&String> = run.failing.values().flatten().collect();
    // A compiler error names no test or script the run's failures could be compared with.
    let signatures: Vec<&String> = signatures
        .iter()
        .filter(|s| !mason_core::ci_watch::is_error_sig(s))
        .collect();
    !run.green
        && (signatures.is_empty()
            || failing.is_empty()
            || signatures.iter().any(|s| {
                let s = mason_core::ci_watch::short(s);
                failing
                    .iter()
                    .any(|f| f.ends_with(s) || s.ends_with(f.as_str()))
            }))
}

/// Run `suites` over `commit` in a checkout of its own. An error proves nothing either way.
#[allow(clippy::too_many_arguments)]
fn run_for_revert(
    d: &Arc<Daemon>,
    p: &crate::config::ProjectCfg,
    pid: ProjectId,
    def: &mason_definition::Definition,
    suites: &[String],
    commit: &str,
    batch: u64,
    what: &str,
) -> Result<crate::suites::OverRun, String> {
    let wt = d.cfg.landing_dir().join(format!("{}-revert", p.id));
    let log_dir = d
        .cfg
        .task_dir(0)
        .parent()
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf)
        .join("batches")
        .join(batch.to_string());
    let lock = d.repo_lock(pid);
    {
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        git::remove_worktree(&p.path, &wt);
        git::run(
            &p.path,
            &["worktree", "add", "--detach", &wt.to_string_lossy(), commit],
        )
        .map_err(|e| e.to_string())?;
    }
    let result = crate::jobs::setup_checkout(def, &wt).and_then(|()| {
        // The slots of the suites that run here, ranked as a landing: the base is red.
        let here: Vec<String> = suites
            .iter()
            .filter(|n| {
                !def.testing
                    .suite(n)
                    .is_some_and(|s| crate::remote::suite_goes_remote(d, &p.id, None, s))
            })
            .cloned()
            .collect();
        let needs = suites_needs(def, &here);
        let lease = if !needs.exclusive && needs.amounts.is_empty() {
            None
        } else {
            if needs.amounts.keys().any(|n| n.starts_with("device:")) {
                d.targets.declare_all(d);
            }
            for name in needs.amounts.keys() {
                if !name.starts_with("llm:") && !name.starts_with("device:") {
                    d.broker
                        .declare(name, def.resources.get(name).copied().unwrap_or(1));
                }
            }
            let rank = mason_scheduler::Rank::new(false, 0, 0, now_ms(), 0, false).landing();
            let label = format!("revert check of batch #{batch}");
            let alive = || !d.landing.draining();
            let lease = d
                .broker
                .acquire_beside(TaskId(0), &label, rank, needs.clone(), &alive, &mut |_| {})
                .map_err(|_| "an update is waiting to take over".to_string())?;
            Some(lease)
        };
        let cover = crate::suites::BatchCover {
            held: lease.as_ref().map(|_| needs),
            ..Default::default()
        };
        let r = crate::suites::run_over(
            d,
            p,
            def,
            suites,
            &wt,
            commit,
            &log_dir,
            &format!("b{batch}-{what}"),
            None,
            // `commit` is the tree under test: only a known-red test may excuse a red.
            false,
            &crate::suites::Members::default(),
            false,
            &cover,
            None,
        );
        drop(lease);
        match (&r.network, r.unfinished.keys().next()) {
            (Some(why), _) => Err(why.clone()),
            (None, Some(suite)) => Err(format!("{suite} was cut off at its time limit")),
            (None, None) => Ok(r),
        }
    });
    let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
    git::remove_worktree(&p.path, &wt);
    result
}

fn revert_check(
    d: &Arc<Daemon>,
    pid: ProjectId,
    c: &Suspect,
    mut facts: Facts,
) -> Result<(), String> {
    let p = d.project(pid).ok_or("no such project")?.clone();
    let cfg = load_config(d, pid)?;
    if cfg.mode.uses_pr() {
        tracing::info!(
            batch = c.batch,
            "not reverted: the project lands by pull request"
        );
        return Ok(());
    }
    let def = d.current_def(pid);
    let suites = covering_suites(&def, &c.jobs);
    if suites.is_empty() {
        tracing::info!(
            batch = c.batch,
            "not reverted: no suite lists {} in `ci_jobs`",
            c.jobs.join(", ")
        );
        return Ok(());
    }
    let merge = run_for_revert(d, &p, pid, &def, &suites, &c.head, c.batch, "merge")?;
    facts.merge_red = Some(same_red(&merge, &c.signatures));
    if facts.merge_red == Some(true) {
        let parent = run_for_revert(d, &p, pid, &def, &suites, &c.parent, c.batch, "parent")?;
        facts.parent_green = Some(parent.green);
    }
    let red = format!(
        "{} red on {}; {} red at the merge of batch #{} ({}) and green at its parent {}",
        c.jobs.join(", "),
        p.base,
        merge.failed.iter().cloned().collect::<Vec<_>>().join(", "),
        c.batch,
        c.head,
        c.parent
    );
    let row = |action: &str, revert: &str, detail: String| mason_store::RevertRow {
        batch: c.batch,
        project: p.id.clone(),
        at: now_ms(),
        action: action.to_string(),
        red_sha: c.red_sha.clone(),
        revert: revert.to_string(),
        detail,
    };
    match revert_blame::decide(&facts) {
        Action::DryRun => {
            let tasks: Vec<String> = c.tasks.iter().map(|t| format!("#{t}")).collect();
            let detail = format!(
                "dry run: would revert batch #{} and reopen {}: {red}",
                c.batch,
                tasks.join(", ")
            );
            tracing::info!(project = %p.id, "{detail}");
            d.store
                .put_revert(&row("dry-run", "", detail))
                .map_err(|e| e.to_string())
        }
        Action::Revert => revert_batch(d, pid, &p, &cfg, &def, &suites, c, &facts, &red, &row),
        Action::Nothing(why) => {
            tracing::info!(batch = c.batch, "not reverted: {why}");
            Ok(())
        }
        Action::Hold(why) => {
            tracing::info!(batch = c.batch, "not reverted: {why}");
            Ok(())
        }
        Action::Verify => Err("a run gave no answer".into()),
    }
}

/// Put the base back to what it was without the batch, push it as a landing is pushed, and send
/// the batch's tasks back to developing.
#[allow(clippy::too_many_arguments)]
fn revert_batch(
    d: &Arc<Daemon>,
    pid: ProjectId,
    p: &crate::config::ProjectCfg,
    cfg: &LandingConfig,
    def: &mason_definition::Definition,
    suites: &[String],
    c: &Suspect,
    facts: &Facts,
    red: &str,
    row: &dyn Fn(&str, &str, String) -> mason_store::RevertRow,
) -> Result<(), String> {
    let remote = if cfg.mode.local_only() {
        None
    } else {
        p.remote.as_deref()
    };
    let base_ref = remote.map_or_else(|| p.base.clone(), |r| format!("{r}/{}", p.base));
    let held = |why: String| {
        tracing::warn!(project = %p.id, batch = c.batch, "not reverted: {why}");
        d.store
            .put_revert(&row("held", "", why))
            .map_err(|e| e.to_string())
    };
    let wt = d.cfg.landing_dir().join(format!("{}-revert", p.id));
    let lock = d.repo_lock(pid);
    let tasks: Vec<String> = c.tasks.iter().map(|t| format!("#{t}")).collect();
    // The revert commit, on the base as it is now.
    let made: Result<String, String> = {
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(r) = remote {
            git::run(&p.path, &["fetch", "--prune", r]).map_err(|e| e.to_string())?;
        }
        let tip = git::rev_parse(&p.path, &base_ref).map_err(|e| e.to_string())?;
        if !git::is_ancestor(&p.path, &c.head, &tip) {
            Err(format!("{} no longer holds the batch", p.base))
        } else {
            // A commit on the batch's merge whose tree is the parent's: picked onto the tip,
            // it takes out what the batch added and nothing that came after.
            let message = format!(
                "Revert batch #{} (tasks {})\n\n{red}.",
                c.batch,
                tasks.join(", ")
            );
            let tree = format!("{}^{{tree}}", c.parent);
            let undo = git::run(
                &p.path,
                &["commit-tree", &tree, "-p", &c.head, "-m", &message],
            )
            .map_err(|e| e.to_string())?;
            git::remove_worktree(&p.path, &wt);
            git::run(
                &p.path,
                &["worktree", "add", "--detach", &wt.to_string_lossy(), &tip],
            )
            .map_err(|e| e.to_string())?;
            match git::run(&wt, &["cherry-pick", undo.trim()]) {
                Ok(_) => git::rev_parse(&wt, "HEAD").map_err(|e| e.to_string()),
                Err(e) => Err(format!("the revert does not apply to {}: {e}", p.base)),
            }
        }
    };
    let drop_wt = || {
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        git::remove_worktree(&p.path, &wt);
    };
    let commit = match made {
        Ok(c) => c,
        Err(why) => {
            drop_wt();
            return held(why);
        }
    };
    let tree_of = |c: &str| git::rev_parse(&p.path, &format!("{c}^{{tree}}")).ok();
    if tree_of(&commit) != tree_of(&c.parent) {
        // Something came after the batch: this tree was not tested yet. The run takes the
        // checkout over, and the commit stays in the repository.
        drop_wt();
        let r = run_for_revert(d, p, pid, def, suites, &commit, c.batch, "revert")?;
        if !r.green {
            return held(format!("the base without the batch is red too ({commit})"));
        }
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        git::run(
            &p.path,
            &[
                "worktree",
                "add",
                "--detach",
                &wt.to_string_lossy(),
                &commit,
            ],
        )
        .map_err(|e| e.to_string())?;
    }
    let pushed: Result<(), String> = {
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        // The runs took a while: ask again who may be reverted.
        let rows = d.store.reverts(&p.id).map_err(|e| e.to_string())?;
        let again = Facts {
            held: revert_blame::held(d, p, c.batch, &c.head, &c.tasks),
            reverts_today: revert_blame::reverts_today(&rows, now_ms()),
            ..facts.clone()
        };
        match revert_blame::decide(&again) {
            Action::Revert => {
                // Recorded before the push, so a revert counts against the cap from here.
                d.store
                    .put_revert(&row("reverting", &commit, red.to_string()))
                    .map_err(|e| e.to_string())?;
                let r = mason_landing::promote::promote(
                    &p.path,
                    &wt,
                    remote,
                    &p.base,
                    &base_ref,
                    &commit,
                    &d.cfg.network_backoff,
                );
                if r.is_err() {
                    let _ = d.store.clear_revert(c.batch);
                }
                r.map_err(|e| format!("could not push the revert: {e:?}"))
            }
            other => Err(format!("no longer to be reverted: {other:?}")),
        }
    };
    drop_wt();
    pushed?;
    d.store
        .put_revert(&row("reverted", &commit, red.to_string()))
        .map_err(|e| e.to_string())?;
    tracing::warn!(project = %p.id, batch = c.batch, revert = %commit, "reverted: {red}");
    for task in &c.tasks {
        let applied = {
            let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
            reapply_branch(d, p, *task, c, &commit, &wt)
        };
        let _ = d.store.clear_task_step_green(*task);
        let _ = d.store.clear_landing_flag(*task);
        let reason = format!("reverted from {}: {red}", p.base);
        let branch_text = match applied {
            Ok(m) => format!("Your branch starts at the revert, with your change applied again (from {m}). Fix it there."),
            Err(why) => format!(
                "Your branch starts at the revert, without your change ({why}). Bring it back from {} and fix it.",
                c.head
            ),
        };
        let feedback = format!(
            "Your change landed in batch #{} and turned the base red, so it was reverted in {commit}.\n\n\
             {red}.\n\n{branch_text}",
            c.batch
        );
        crate::jobs::reopen(d, TaskId(*task), &reason, &feedback);
    }
    let _ = d.store.clear_ci_freeze(&p.id);
    let _ = d.reload_definition(pid);
    d.landing.wake();
    Ok(())
}

/// Start the task's branch again at the revert and apply its own merge on top, so that its next
/// landing carries the change (the old head is already in the base, and would count as landed).
/// Returns the merge applied.
fn reapply_branch(
    d: &Daemon,
    p: &crate::config::ProjectCfg,
    task: u64,
    c: &Suspect,
    revert: &str,
    wt: &Path,
) -> Result<String, String> {
    let branch = p.branch(task);
    git::remove_worktree(&p.path, &p.worktree(&d.cfg, task));
    git::run(&p.path, &["branch", "-f", &branch, revert]).map_err(|e| e.to_string())?;
    let merges = git::run(
        &p.path,
        &[
            "log",
            "--first-parent",
            "--merges",
            "--format=%H %s",
            &format!("{}..{}", c.parent, c.head),
        ],
    )
    .map_err(|e| e.to_string())?;
    let subject = format!("Merge branch '{branch}'");
    let merge = merges
        .lines()
        .filter_map(|l| l.split_once(' '))
        .find(|(_, s)| *s == subject)
        .map(|(h, _)| h.to_string())
        .ok_or("its merge is not in the batch")?;
    git::remove_worktree(&p.path, wt);
    git::run(
        &p.path,
        &["worktree", "add", &wt.to_string_lossy(), &branch],
    )
    .map_err(|e| e.to_string())?;
    let picked = git::run(wt, &["cherry-pick", "-m", "1", &merge]);
    if picked.is_err() {
        let _ = git::run(wt, &["cherry-pick", "--abort"]);
    }
    git::remove_worktree(&p.path, wt);
    picked.map_err(|e| format!("it does not apply: {e}"))?;
    Ok(merge)
}

/// A hold for suites that run here (`local`) and on GitHub (`units`): the local slots plus the
/// runner units, and nothing of this machine for a suite that runs on GitHub.
fn hold_needs(
    mut local: mason_scheduler::Needs,
    units: std::collections::BTreeMap<String, u32>,
) -> mason_scheduler::Needs {
    for (k, v) in units {
        let have = local.amounts.entry(k).or_insert(0);
        *have = (*have).max(v);
    }
    local
}

/// What running these suites holds: each suite's `uses` and its environment's,
/// the largest of each, as the test step's own acquisition computes it.
pub(crate) fn suites_needs(
    def: &mason_definition::Definition,
    names: &[String],
) -> mason_scheduler::Needs {
    let mut n = mason_scheduler::Needs::default();
    for s in names.iter().filter_map(|s| def.testing.suite(s)) {
        let mut uses = s.uses.clone();
        if let Some(e) = def.testing.environment(&s.env) {
            if let Some(kind) = crate::targets::kind_of_env(e) {
                let u = uses.entry(kind.capability()).or_insert(0);
                *u = (*u).max(1);
            }
            for (k, v) in &e.uses {
                let u = uses.entry(k.clone()).or_insert(0);
                *u = (*u).max(*v);
            }
        }
        let more = crate::sched::needs_of(&uses, None);
        n.exclusive |= more.exclusive;
        for (k, v) in more.amounts {
            let have = n.amounts.entry(k).or_insert(0);
            *have = (*have).max(v);
        }
    }
    n
}

/// Does this CI judge its failed jobs? GitHub Actions only when `infra_judge` is on (it
/// lists failed jobs, with their logs, either way); another kind judges when it says so.
/// Holds `ci_focus` for the length of a search and clears it however the search ends.
/// What the round that split a red batch and parked tasks leaves for the next round (#2262): the
/// tree it verified and what it found, so the next round can re-check only what removing the
/// parked tasks could change.
struct SplitCarry {
    /// The base tip of the red round.
    base_tip: String,
    /// The union the red round verified.
    tested_head: String,
    /// The tasks still in the batch, with the heads the red round tested.
    rest: Vec<(u64, String)>,
    /// The suites the red round ran.
    suites: Vec<String>,
    /// The tests that were red, by suite: the bisect ran these alone.
    failing: BTreeMap<String, Vec<String>>,
    /// Why the red round vouches for nothing beyond what it ran, when it does not.
    why_not: Option<String>,
    /// The members of this batch that landed early from the red round's split, and the
    /// commits their landings made on the base (#2775).
    early: Vec<u64>,
    early_commits: Vec<String>,
}

/// The re-check after a split (#2262): each batch-tier suite's pick over what the parked tasks
/// changed (`None`: nothing to run), and the red tests run on the remaining union.
struct DeltaPlan {
    tested_head: String,
    picks: BTreeMap<String, Option<mason_testing::Suite>>,
    failing: BTreeMap<String, Vec<String>>,
    summary: String,
}

/// The `verify_kept` filter of a re-check after a split (#2262): `split-delta|...`, never equal to a
/// round's `full|...` or a rerun's filter, so its result is never taken for a whole verification.
pub fn split_delta_filter(
    suites: &[String],
    tested_head: &str,
    failing: &BTreeMap<String, Vec<String>>,
    narrow: &str,
) -> String {
    format!(
        "split-delta|{}|from={tested_head}|failing={failing:?}|narrow={narrow}",
        suites.join(",")
    )
}

/// A suite's rerun of what a cut-off run did not finish (decision 2463).
#[derive(Clone)]
struct CutRest {
    suite: mason_testing::Suite,
    /// The groups it runs.
    rest: Vec<String>,
    /// For the batch note.
    note: String,
}

/// The rerun of the test binaries that held a red's failing tests ([`Runner::narrow_rerun`]).
struct NarrowRerun {
    def: mason_definition::Definition,
    cut: BTreeMap<String, CutRest>,
    binaries: usize,
    /// `suite: -p a --test b`, one per red suite.
    flags: Vec<String>,
}

/// Clears [`Runner::cut_rest`] when the rerun is over, however it ends.
struct CutGuard<'a>(&'a Mutex<BTreeMap<String, CutRest>>);

impl Drop for CutGuard<'_> {
    fn drop(&mut self) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }
}

/// Clears [`Runner::split_delta`] when the re-check is over, however it ends.
struct DeltaGuard<'a>(&'a Mutex<Option<BTreeMap<String, Option<mason_testing::Suite>>>>);

impl Drop for DeltaGuard<'_> {
    fn drop(&mut self) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
}

struct FocusGuard<'a>(&'a Mutex<Option<Vec<String>>>);

impl<'a> FocusGuard<'a> {
    fn set(m: &'a Mutex<Option<Vec<String>>>, v: Option<Vec<String>>) -> Self {
        *m.lock().unwrap_or_else(|e| e.into_inner()) = v;
        FocusGuard(m)
    }
}

impl Drop for FocusGuard<'_> {
    fn drop(&mut self) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
}

/// The files the coverage map says the tests named `names` execute (the name is the test's own,
/// as the failure printed it: the whole libtest name or its last part).
fn covered_files_of(map: &crate::covmap::CoverageMap, names: &[String]) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for key in map.test_keys() {
        let Some((_, test)) = crate::covmap::split_key(key) else {
            continue;
        };
        if !names.iter().any(|n| {
            n == test || test.ends_with(&format!("::{n}")) || n.ends_with(&format!("::{test}"))
        }) {
            continue;
        }
        for f in map.fns_of(key) {
            out.insert(crate::covmap::key_file(f).to_string());
        }
    }
    out
}

/// A focused verdict as the state and detail the landing's CI wait reads. A job that gave no
/// answer is a red whose every failed job is infrastructure (`infra` set), so `ci_verify`
/// treats it as the CI not having verified anything, never as a task's red.
fn focus_state(
    v: mason_adapter_api::service::FocusVerdict,
    focus: &[String],
) -> (CiState, Vec<mason_adapter_api::service::CiRunJobs>) {
    use mason_adapter_api::service::FocusVerdict as F;
    let red = |jobs: Vec<mason_adapter_api::service::JobFailure>, what: &str| {
        let failed: Vec<String> = jobs.iter().map(|j| j.job.clone()).collect();
        CiState::Red {
            summary: format!(
                "{} {what} (judged by {} alone)",
                failed.join(", "),
                focus.join(", ")
            ),
            failed,
            jobs,
        }
    };
    match v {
        F::Pending(d) => (CiState::Pending, d),
        F::Green => (CiState::Green, vec![]),
        F::Red(j) => (red(j, "red"), vec![]),
        F::NotVerified(j) => (red(j, "gave no answer"), vec![]),
    }
}

/// The most reruns of jobs that never got a runner one CI wait makes (#3800).
const CI_JOB_RERUNS: u32 = 3;

/// What became of a red whose every failed job never got a runner.
enum Starved {
    /// The jobs were asked to run again.
    Rerun,
    /// The red is an attempt already rerun, still being read: keep waiting.
    Wait,
    /// No rerun: the red stands.
    Red,
}

/// Whether `asked` (`run:attempt,...`) holds this run at this attempt or a later one.
fn asked_already(asked: &str, r: &mason_adapter_api::service::RedRun) -> bool {
    asked.split(',').any(|a| {
        a.split_once(':')
            .is_some_and(|(id, n)| id == r.id && n.parse::<u32>().is_ok_and(|n| n >= r.attempt))
    })
}

/// What a landing's CI has to show, from `[ci]`.
fn ci_rule(c: &crate::config::CiCfg) -> mason_adapter_api::service::CiRule {
    mason_adapter_api::service::CiRule {
        workflow: match &c.kind {
            crate::config::CiKind::GithubActions { workflow, .. } => workflow.clone(),
            _ => None,
        },
        required: c.required.clone(),
    }
}

/// "Nothing was verified" as the state the CI wait reads: a red whose only job is infrastructure
/// (`infra` set), so `ci_verify` holds the batch and blames no task, as for a focused job that
/// gave no answer.
fn not_verified_state(why: &str) -> (CiState, Vec<mason_adapter_api::service::CiRunJobs>) {
    let text = format!("not verified: {why}");
    (
        CiState::Red {
            failed: vec!["CI".into()],
            summary: text.clone(),
            jobs: vec![mason_adapter_api::service::JobFailure {
                workflow: String::new(),
                job: "CI".into(),
                infra: Some(text),
                log: None,
                url: None,
            }],
        },
        vec![],
    )
}

fn judges(c: &crate::config::CiCfg) -> bool {
    c.infra_judge || !matches!(c.kind, crate::config::CiKind::GithubActions { .. })
}

/// The progress record's form of a CI's job counts.
fn breakdown(j: &CiJobCounts) -> mason_core::progress::JobBreakdown {
    mason_core::progress::JobBreakdown {
        queued: j.queued,
        running: j.running,
        succeeded: j.succeeded,
        failed: j.failed,
        running_names: j.running_names.clone(),
    }
}

/// "7 jobs: 2 queued, 1 running (macOS build), 3 passed, 1 failed"; states with no jobs are left out.
fn jobs_summary(j: &CiJobCounts) -> String {
    let mut parts = vec![];
    if j.queued > 0 {
        parts.push(format!("{} queued", j.queued));
    }
    if j.running > 0 {
        let mut r = format!("{} running", j.running);
        if !j.running_names.is_empty() {
            r.push_str(&format!(" ({})", j.running_names.join(", ")));
        }
        parts.push(r);
    }
    if j.succeeded > 0 {
        parts.push(format!("{} passed", j.succeeded));
    }
    if j.failed > 0 {
        parts.push(format!("{} failed", j.failed));
    }
    format!(
        "{} {}{}{}",
        j.total,
        if j.total == 1 { "job" } else { "jobs" },
        if parts.is_empty() { "" } else { ": " },
        parts.join(", ")
    )
}

#[cfg(test)]
mod idle_tests {
    use super::*;

    #[test]
    fn idle_spell_ends_when_a_batch_runs_or_the_queue_empties() {
        let p = ProjectId(1);
        let mut s = State::default();
        let d = Duration::from_millis(500);
        s.note_idle(p, true, false, d);
        s.note_idle(p, true, false, d);
        assert_eq!(s.idle_ms.get(&p).copied(), Some(1000));
        s.note_idle(p, true, true, d);
        assert_eq!(s.idle_ms.get(&p).copied(), None);
        s.note_idle(p, true, false, d);
        s.note_idle(p, false, false, d);
        assert_eq!(s.idle_ms.get(&p).copied(), None);
    }

    #[test]
    fn a_deliberate_hold_resets_the_idle_spell() {
        let p = ProjectId(1);
        let mut s = State::default();
        s.note_idle(p, true, false, Duration::from_millis(500));
        // What a drain, an unread configuration or a freeze does in `form_and_start`.
        s.idle_ms.remove(&p);
        assert_eq!(s.idle_ms.get(&p).copied(), None);
    }
}

/// Is this failing test one of `ci_gates`' repository checks (fmt, SPDX)?
fn is_gate_test(name: &str) -> bool {
    let n = name.rsplit("::").next().unwrap_or(name);
    n == "workspace_is_fmt_clean" || n.contains("spdx")
}

/// `s` without ANSI escape sequences (CSI `ESC [ ... final`, and other two-byte escapes):
/// GitHub's runs colour cargo's output, which hides `-->` from the line parsers.
pub(crate) fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c != '\u{1b}' {
            out.push(c);
            continue;
        }
        if it.next() == Some('[') {
            for n in it.by_ref() {
                if ('\u{40}'..='\u{7e}').contains(&n) {
                    break;
                }
            }
        }
    }
    out
}

/// Does a path as a lint printed it name the repo-relative `known` path? Equal after a leading
/// `./`, or an absolute printed path ends with `/` + `known`, as when the lint ran on a runner or
/// node and printed its checkout path. The match is on whole components, so `xlib.rs` is not
/// `lib.rs`. A relative printed path is already repo-relative, so `crates/a/Cargo.toml` never
/// names the top-level `Cargo.toml`.
fn path_names(printed: &str, known: &str) -> bool {
    let p = printed.trim_start_matches("./");
    let k = known.trim_start_matches("./");
    !k.is_empty()
        && (p == k
            || (p.starts_with('/') && p.strip_suffix(k).is_some_and(|head| head.ends_with('/'))))
}

/// The distinct files a lint's output names, without lines: rustfmt's `Diff in file:line`
/// and clippy's `--> file:line:col`, plus the repository's own guards' `<path>: <message>` and
/// `<path>:<line>: <message>`, the last only for a path in `known` (the batch's union diff), so
/// a prose line with a colon never names a file. A path that ends in one of `known` (an absolute
/// path from a runner or node) is returned as that repo-relative `known` path.
fn lint_files(output: &str, known: &[String]) -> Vec<String> {
    let norm = |f: &str| f.trim_start_matches("./").to_string();
    let output = strip_ansi(output);
    let mut v: Vec<String> = vec![];
    for l in output.lines() {
        let t = l.trim();
        let f = if let Some(r) = t.strip_prefix("--> ") {
            r.rsplitn(3, ':').last().map(str::to_string)
        } else if let Some(r) = t.strip_prefix("Diff in ") {
            let r = r.split(" at line ").next().unwrap_or(r);
            let r = r.trim_end_matches(':');
            Some(match r.rsplit_once(':') {
                Some((f, n)) if n.chars().all(|c| c.is_ascii_digit()) => f.to_string(),
                _ => r.to_string(),
            })
        } else if let Some((head, _)) = t.split_once(": ") {
            let path = match head.rsplit_once(':') {
                Some((f, n)) if !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()) => f,
                _ => head,
            };
            let path = norm(path);
            known.iter().find(|k| path_names(&path, k)).map(|k| norm(k))
        } else {
            None
        };
        let f = f.map(|f| {
            known
                .iter()
                .find(|k| path_names(&f, k))
                .map_or(f, |k| norm(k))
        });
        if let Some(f) = f {
            if !f.is_empty() && !v.contains(&f) {
                v.push(f);
            }
        }
    }
    v
}

/// Output marks of a registry or network failure (#2491).
const ENV_LINT_MARKS: [&str; 9] = [
    "download of config.json failed",
    "failed to download from",
    "failed to get successful HTTP response",
    "failed to query replaced source registry",
    "Could not resolve host",
    "failed to lookup address information",
    "Connection reset by peer",
    "Connection timed out",
    "spurious network error",
];

/// Did a lint fail for the network rather than for the code? Its output shows a registry or
/// network error and names no file the batch changed.
fn env_lint_failure(output: &str, known: &[String]) -> bool {
    let out = strip_ansi(output);
    ENV_LINT_MARKS.iter().any(|m| out.contains(m)) && lint_files(&out, known).is_empty()
}

/// The tasks whose diff touches one of `files`. A lint path matches a diff path when they are
/// equal (a leading `./` ignored) or the lint path ends with `/` + the diff path (see
/// `path_names`), so absolute paths printed on a runner or node still blame the right task.
fn blame_by_files(
    files: &[String],
    active: &[BatchTask],
    fps: &HashMap<u64, Footprint>,
) -> Vec<u64> {
    active
        .iter()
        .filter(|t| {
            fps.get(&t.id).is_some_and(|fp| {
                fp.files
                    .iter()
                    .any(|x| files.iter().any(|f| path_names(f, x)))
            })
        })
        .map(|t| t.id)
        .collect()
}

/// One rustc error read from a lint or build output (#2821).
#[derive(Debug, Clone, PartialEq, Eq)]
struct CompileError {
    /// `E0063`, or empty for an error with no code (a clippy lint under `-D warnings`).
    code: String,
    message: String,
    /// `file:line:col` of the first `-->` after the header; empty when none.
    place: String,
    /// The backticked names of the message.
    names: Vec<String>,
    /// For E0061: the function the call has the wrong arguments for, from its definition note.
    callee: String,
}

/// The last `::` segment of a path, without generics, references or `mut`.
fn short_type(s: &str) -> String {
    let s = s.trim().trim_start_matches('&').trim_start_matches("mut ");
    let s = s.split('<').next().unwrap_or(s);
    s.rsplit("::").next().unwrap_or(s).trim().to_string()
}

/// Every rustc error of `output` that has a `-->` place.
fn compile_errors(output: &str) -> Vec<CompileError> {
    let out = strip_ansi(output);
    let mut errs: Vec<CompileError> = vec![];
    let mut cur: Option<CompileError> = None;
    let mut want_fn = false;
    for l in out.lines() {
        let t = l.trim();
        if let Some(rest) = t.strip_prefix("error") {
            if let Some(e) = cur.take() {
                if !e.place.is_empty() {
                    errs.push(e);
                }
            }
            let (code, msg) = if let Some(r) = rest.strip_prefix('[') {
                match r.split_once("]: ") {
                    Some((c, m)) => (c.to_string(), m.to_string()),
                    None => continue,
                }
            } else if let Some(m) = rest.strip_prefix(": ") {
                (String::new(), m.to_string())
            } else {
                continue;
            };
            let names = msg
                .split('`')
                .skip(1)
                .step_by(2)
                .map(str::to_string)
                .collect();
            want_fn = code == "E0061";
            cur = Some(CompileError {
                code,
                message: msg,
                place: String::new(),
                names,
                callee: String::new(),
            });
            continue;
        }
        let Some(e) = cur.as_mut() else { continue };
        if let Some(p) = t.strip_prefix("--> ") {
            if e.place.is_empty() {
                e.place = p.to_string();
            }
        } else if want_fn && e.callee.is_empty() {
            if let Some((_, r)) = t.split_once("fn ") {
                let n: String = r
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .collect();
                if !n.is_empty() && !t.starts_with("error") {
                    e.callee = n;
                }
            }
        }
    }
    if let Some(e) = cur {
        if !e.place.is_empty() {
            errs.push(e);
        }
    }
    errs
}

/// What the errors of a lint output say, as one comparable string: each error's code, message
/// and place, sorted. Two rounds with the same signature failed the same way.
fn error_signature(output: &str) -> String {
    let mut v: Vec<String> = compile_errors(output)
        .iter()
        .map(|e| format!("{}|{}|{}", e.code, e.message, e.place))
        .collect();
    v.sort();
    v.dedup();
    v.join("\n")
}

/// What a compile error says was changed, to find the task that changed it.
enum Wanted {
    /// A field of a struct.
    Field { owner: String, name: String },
    /// A method or function, with its type when the message names one.
    Func { owner: String, name: String },
    /// A type, function, module or import by name.
    Item { name: String },
}

fn wanted_of(e: &CompileError) -> Vec<Wanted> {
    let n = &e.names;
    match e.code.as_str() {
        "E0063" if n.len() >= 2 => {
            let owner = short_type(&n[n.len() - 1]);
            n[..n.len() - 1]
                .iter()
                .map(|f| Wanted::Field {
                    owner: owner.clone(),
                    name: f.clone(),
                })
                .collect()
        }
        "E0560" if n.len() >= 2 => vec![Wanted::Field {
            owner: short_type(&n[0]),
            name: n[1].clone(),
        }],
        "E0609" if n.len() >= 2 => vec![Wanted::Field {
            owner: short_type(&n[1]),
            name: n[0].clone(),
        }],
        "E0599" if !n.is_empty() => vec![Wanted::Func {
            owner: n.get(1).map(|s| short_type(s)).unwrap_or_default(),
            name: n[0].clone(),
        }],
        "E0061" if !e.callee.is_empty() => vec![Wanted::Func {
            owner: String::new(),
            name: e.callee.clone(),
        }],
        "E0433" | "E0425" | "E0432" => n
            .iter()
            .map(|s| Wanted::Item {
                name: short_type(s),
            })
            .filter(|w| matches!(w, Wanted::Item { name } if !name.is_empty()))
            .collect(),
        _ => vec![],
    }
}

fn has_word(hay: &str, w: &str) -> bool {
    if w.is_empty() {
        return false;
    }
    hay.match_indices(w).any(|(i, _)| {
        let before = hay[..i].chars().next_back();
        let after = hay[i + w.len()..].chars().next();
        let ident = |c: char| c.is_alphanumeric() || c == '_';
        !before.is_some_and(ident) && !after.is_some_and(ident)
    })
}

/// A line without its visibility (`pub`, `pub(crate)`).
fn no_vis(body: &str) -> &str {
    let b = body.trim_start();
    match b.strip_prefix("pub") {
        Some(r) if r.starts_with(' ') => r.trim_start(),
        Some(r) if r.starts_with('(') => r.split_once(')').map_or(b, |(_, x)| x.trim_start()),
        _ => b,
    }
}

/// How well a task's diff matches a wanted change: 2 inside the named type's declaration or
/// impl, 1 by name only, 0 not at all.
fn diff_matches(diff: &str, w: &Wanted) -> u8 {
    let mut best = 0u8;
    let mut decl = String::new();
    let none = String::new();
    for l in diff.lines() {
        if l.starts_with("diff --git") {
            decl.clear();
            continue;
        }
        if l.starts_with("+++") || l.starts_with("---") {
            continue;
        }
        if let Some(h) = l.strip_prefix("@@") {
            decl = h.rsplit("@@").next().unwrap_or("").trim().to_string();
            continue;
        }
        let changed = l.starts_with('+') || l.starts_with('-');
        let body = no_vis(l.get(1..).unwrap_or("")).trim();
        if ["struct ", "enum ", "union ", "trait ", "impl"]
            .iter()
            .any(|k| body.starts_with(k))
        {
            decl = body.to_string();
            if !changed {
                continue;
            }
        }
        if !changed {
            continue;
        }
        let (hit, owner) = match w {
            Wanted::Field { owner, name } => (
                body.strip_prefix(name.as_str())
                    .is_some_and(|r| r.trim_start().starts_with(':')),
                owner,
            ),
            Wanted::Func { owner, name } => (
                body.contains(&format!("fn {name}(")) || body.contains(&format!("fn {name}<")),
                owner,
            ),
            Wanted::Item { name } => (
                [
                    "struct ", "enum ", "fn ", "mod ", "type ", "trait ", "const ", "static ",
                    "use ",
                ]
                .iter()
                .any(|k| no_vis(body).starts_with(k) || body.starts_with(k))
                    && has_word(body, name),
                &none,
            ),
        };
        if hit {
            if owner.is_empty() || has_word(&decl, owner) || matches!(w, Wanted::Item { .. }) {
                return 2;
            }
            best = 1;
        }
    }
    best
}

/// The tasks whose diff made `output`'s compile errors, each with what to tell it (#2821).
/// `diffs` is each batch task's own diff against the base. An error is blamed on the tasks
/// whose diff adds, removes or renames the field, method or item it names, in the declaration
/// of the type it names when a diff shows one; by name alone when none does. An error no
/// diff explains blames no one, so the caller falls back to the file the error shows in.
fn blame_by_cause(output: &str, diffs: &[(u64, String)]) -> Vec<(u64, String)> {
    let mut out: Vec<(u64, String)> = vec![];
    for e in compile_errors(output) {
        for w in wanted_of(&e) {
            let scores: Vec<(u64, u8)> = diffs
                .iter()
                .map(|(id, d)| (*id, diff_matches(d, &w)))
                .collect();
            let top = scores.iter().map(|s| s.1).max().unwrap_or(0);
            if top == 0 {
                continue;
            }
            let fix = match &w {
                Wanted::Field { owner, .. } => format!(
                    "give the new field a Default and end each `{owner} {{ .. }}` literal with `..Default::default()` (CLAUDE.md \"Shared structs\"); find the literals with `git grep \"{owner} {{\"`"
                ),
                _ => "update every caller or use of it, or keep the old form working".to_string(),
            };
            let ev = format!(
                "{}: {} (at {}); your diff changes what it names; {fix}",
                if e.code.is_empty() { "error" } else { &e.code },
                e.message,
                e.place
            );
            for (id, _) in scores.iter().filter(|s| s.1 == top) {
                match out.iter_mut().find(|(i, _)| i == id) {
                    Some((_, t)) => {
                        if !t.contains(&ev) && t.matches("; also: ").count() < 2 {
                            t.push_str(&format!("; also: {ev}"));
                        }
                    }
                    None => out.push((*id, ev.clone())),
                }
            }
        }
    }
    out
}

/// The `file:line` places a lint's output points at: clippy's `--> file:line:col` and
/// rustfmt's `Diff in file:line`. At most ten, as ` (at a.rs:1, b.rs:2)`; empty when none.
fn lint_places(output: &str) -> String {
    let output = strip_ansi(output);
    let mut seen: Vec<String> = vec![];
    for l in output.lines() {
        let t = l.trim();
        let place = if let Some(r) = t.strip_prefix("--> ") {
            r.rsplit_once(':').map(|(f, _)| f.to_string())
        } else if let Some(r) = t.strip_prefix("Diff in ") {
            r.split(" at line ")
                .next()
                .map(|f| f.trim_end_matches(':').to_string())
                .map(|f| match t.rsplit_once(" at line ") {
                    Some((_, n)) => format!("{f}:{}", n.trim_end_matches(':')),
                    None => f,
                })
        } else {
            None
        };
        if let Some(p) = place {
            if !seen.contains(&p) {
                seen.push(p);
            }
        }
        if seen.len() == 10 {
            break;
        }
    }
    if seen.is_empty() {
        String::new()
    } else {
        format!(" (at {})", seen.join(", "))
    }
}

/// Is this git error "the remote could not be reached" (DNS, route, timeout), as opposed to a
/// refusal?
fn is_network_unreachable(e: &str) -> bool {
    let l = e.to_ascii_lowercase();
    [
        "could not resolve hostname",
        "could not resolve host",
        "network is unreachable",
        "no route to host",
        "connection timed out",
        "operation timed out",
        "connection refused",
        "connection reset",
        "temporary failure in name resolution",
    ]
    .iter()
    .any(|p| l.contains(p))
}

/// How long a landing waits out a GitHub outage, and the first and longest pause between tries.
const OUTAGE_LIMIT_S: u64 = 30 * 60;
const OUTAGE_STEP_S: u64 = 30;
const OUTAGE_STEP_MAX_S: u64 = 300;

/// Run `f`; while it fails with GitHub's outage (not the code's fault), `waiting(total, why)` is
/// told and, after `sleep`, `f` runs again, until [`OUTAGE_LIMIT_S`] has passed. Any other
/// result, or the last outage error, is returned.
fn retry_outage<T>(
    mut f: impl FnMut() -> Result<T, String>,
    mut waiting: impl FnMut(u64, &str),
    sleep: impl Fn(u64),
) -> Result<T, String> {
    let (mut waited, mut step) = (0u64, OUTAGE_STEP_S);
    loop {
        match f() {
            Err(e)
                if crate::hostedcheck::is_outage(&e)
                    && !crate::remote::gave_up_in_place(&e)
                    && waited < OUTAGE_LIMIT_S =>
            {
                waiting(
                    waited,
                    e.trim_start_matches(crate::hostedcheck::OUTAGE_PREFIX),
                );
                sleep(step);
                waited += step;
                step = (step * 2).min(OUTAGE_STEP_MAX_S);
            }
            r => return r,
        }
    }
}

#[cfg(test)]
mod environment_failure_tests {
    use super::environment_failure;

    #[test]
    fn what_the_environment_did_is_told_from_what_the_code_did() {
        for env in [
            "lint: the lint check gave no result (remote environment): no GitHub runner could take the check",
            "lint: the lint check failed twice for the environment on node marmot, not for any task",
            "auditing the task's merges with the base: the step was superseded while waiting",
            "reading the base's numbered files: still failing after 900 s of waiting: index.lock",
            "no result (infrastructure): GitHub did not answer",
        ] {
            assert!(environment_failure(env), "{env}");
        }
        for code in [
            "could not push mason/ci/t12: Permission denied (publickey)",
            "alpha: the batch does not build",
            "the banned-word list cannot be applied: x",
        ] {
            assert!(!environment_failure(code), "{code}");
        }
    }
}

#[cfg(test)]
mod outage_tests {
    use super::*;

    #[test]
    fn a_dns_failure_is_unreachable_and_a_refusal_is_not() {
        assert!(is_network_unreachable(
            "ssh: Could not resolve hostname github.com: nodename nor servname provided, or not known"
        ));
        assert!(!is_network_unreachable(
            "Permission denied (publickey). [remote rejected]"
        ));
    }

    fn outage() -> String {
        format!(
            "{}push rejected; run it again",
            crate::hostedcheck::OUTAGE_PREFIX
        )
    }

    #[test]
    fn an_outage_waits_and_retries_and_fails_no_task() {
        let mut calls = 0;
        let (mut waits, slept) = (vec![], std::cell::RefCell::new(vec![]));
        let r = retry_outage(
            || {
                calls += 1;
                if calls <= 2 {
                    Err(outage())
                } else {
                    Ok("clean")
                }
            },
            |_, why| waits.push(why.to_string()),
            |s| slept.borrow_mut().push(s),
        );
        assert_eq!(r, Ok("clean"));
        assert_eq!(calls, 3);
        assert_eq!(waits.len(), 2);
        assert!(waits[0].starts_with("push rejected"));
        assert_eq!(*slept.borrow(), vec![30, 60]);
    }

    /// #822: a run that already waited at its place three times in a row is the batch's error
    /// at once; there is no second wait around it.
    #[test]
    fn a_run_that_already_waited_in_place_is_not_waited_for_again() {
        let spent = format!(
            "{}no runner picked up x (3 environmental failures in a row, waiting again at its place each time)",
            crate::hostedcheck::OUTAGE_PREFIX
        );
        let mut calls = 0;
        let r: Result<(), String> = retry_outage(
            || {
                calls += 1;
                Err(spent.clone())
            },
            |_, _| panic!("no wait"),
            |_| panic!("no sleep"),
        );
        assert_eq!((r, calls), (Err(spent), 1));
    }

    #[test]
    fn an_outage_that_does_not_end_is_an_error_after_the_limit() {
        let slept = std::cell::Cell::new(0u64);
        let r: Result<(), String> =
            retry_outage(|| Err(outage()), |_, _| {}, |s| slept.set(slept.get() + s));
        assert_eq!(r, Err(outage()));
        assert!(slept.get() >= OUTAGE_LIMIT_S);
    }

    #[test]
    fn another_error_is_not_waited_for() {
        let mut calls = 0;
        let r: Result<(), String> = retry_outage(
            || {
                calls += 1;
                Err("git broke".into())
            },
            |_, _| panic!("no wait"),
            |_| panic!("no sleep"),
        );
        assert_eq!(r, Err("git broke".into()));
        assert_eq!(calls, 1);
    }
}

/// Is every failing name a script the runner never started (`(not run: ...)` or `NOT RUN`)?
/// Such a red proves nothing about any task (#2398).
fn not_run_only(failing: &std::collections::BTreeMap<String, Vec<String>>) -> bool {
    !failing.is_empty()
        && failing
            .values()
            .all(|t| !t.is_empty() && t.iter().all(|n| !crate::exhausted::ran(n)))
}

#[cfg(test)]
mod tests {
    use super::{InBaseMemo, SoloGit, SoloGitMemo};

    fn said(mb: &str) -> SoloGit {
        SoloGit {
            mb: mb.into(),
            moved: None,
        }
    }

    #[test]
    fn solo_git_memo_reuses_a_known_head_at_the_same_tip_and_asks_a_new_one() {
        let mut m = SoloGitMemo::default();
        assert!(m.get("t1", "h1").is_none(), "never asked: ask");
        m.put("t1", "h1", said("mb1"));
        let k = m.get("t1", "h1").expect("same tip, same head: reuse");
        assert_eq!(k.mb, "mb1");
        assert!(k.moved.is_none());
        assert!(m.get("t1", "h2").is_none(), "a new head is asked");
        // The moved-files answer filed later is returned with it.
        m.put(
            "t1",
            "h1",
            SoloGit {
                mb: "mb1".into(),
                moved: Some("a.rs\n".into()),
            },
        );
        assert_eq!(m.get("t1", "h1").unwrap().moved.as_deref(), Some("a.rs\n"));
    }

    #[test]
    fn solo_git_memo_clears_when_the_tip_moves_and_drops_a_stale_put() {
        let mut m = SoloGitMemo::default();
        m.get("t1", "h1");
        m.put("t1", "h1", said("mb1"));
        assert!(m.get("t2", "h1").is_none(), "the tip moved: ask again");
        assert!(m.heads.is_empty());
        // An answer for the old tip, arriving after the memo moved on, is not kept.
        m.put("t1", "h1", said("mb1"));
        assert!(m.get("t2", "h1").is_none(), "an old tip's answer is not kept");
    }

    #[test]
    fn solo_git_memo_forgets_heads_that_left_the_queue() {
        let mut m = SoloGitMemo::default();
        m.get("t1", "a");
        m.put("t1", "a", said("x"));
        m.put("t1", "b", said("y"));
        m.keep_only(&[]);
        assert!(m.get("t1", "a").is_none());
        assert!(m.get("t1", "b").is_none());
    }

    #[test]
    fn in_base_memo_skips_a_known_pair_at_the_same_tip_and_asks_again_after_it_moves() {
        let mut m = InBaseMemo::default();
        assert!(!m.known_not_in("t1", 7, "h1"), "never asked: ask");
        m.note_not_in("t1", 7, "h1");
        assert!(m.known_not_in("t1", 7, "h1"), "same tip, same head: skip");
        assert!(!m.known_not_in("t1", 7, "h2"), "a new head is asked");
        assert!(!m.known_not_in("t1", 8, "h1"), "a new task is asked");
        assert!(!m.known_not_in("t2", 7, "h1"), "the tip moved: ask again");
        assert!(m.not_in.is_empty());
        // An answer for the old tip, arriving after another pass moved the memo on, is dropped.
        m.note_not_in("t1", 7, "h1");
        assert!(!m.known_not_in("t2", 7, "h1"), "an old tip's answer is not kept");
    }

    #[test]
    fn fetch_due_follows_the_age_of_the_last_fetch() {
        use std::time::{Duration, Instant};
        let every = Duration::from_secs(60);
        let now = Instant::now() + Duration::from_secs(1000);
        assert!(super::fetch_due(None, now, every), "never fetched: due");
        assert!(!super::fetch_due(Some(now), now, every), "just now: not due");
        assert!(
            !super::fetch_due(Some(now - Duration::from_secs(59)), now, every),
            "younger than the bound: not due"
        );
        assert!(
            super::fetch_due(Some(now - every), now, every),
            "as old as the bound: due"
        );
        assert!(
            super::fetch_due(Some(now - Duration::from_secs(300)), now, every),
            "older than the bound: due"
        );
        // A clock reading later than `now` is never due (no panic on the subtraction).
        assert!(!super::fetch_due(Some(now + Duration::from_secs(5)), now, every));
    }

    #[test]
    fn in_base_memo_forgets_pairs_that_left_the_queue() {
        let mut m = InBaseMemo::default();
        m.known_not_in("t1", 1, "a");
        m.note_not_in("t1", 1, "a");
        m.note_not_in("t1", 2, "b");
        m.keep_only(&[]);
        assert!(!m.known_not_in("t1", 1, "a"));
        assert!(!m.known_not_in("t1", 2, "b"));
    }

    #[test]
    fn race_cell_first_side_wins() {
        // The fix first: the search's answer is discarded.
        let c = super::RaceCell::new();
        assert!(c.fix_wins("aaa"));
        assert!(!c.search_commits());
        assert_eq!(c.fix_head().as_deref(), Some("aaa"));
        assert!(!c.stopped());
        // The search first: the fix does not win, and the leg is told to stop.
        let c = super::RaceCell::new();
        assert!(c.search_commits());
        assert!(c.stopped());
        assert!(!c.fix_wins("bbb"));
        assert_eq!(c.fix_head(), None);
        assert!(c.search_won());
        // A half landing early closes it the same way (it calls `search_commits`).
        let c = super::RaceCell::new();
        assert!(c.search_commits());
        assert!(c.search_commits());
        assert!(!c.fix_wins("ccc"));
        // The leg may confirm its own win twice, never another commit.
        let c = super::RaceCell::new();
        assert!(c.fix_wins("ddd"));
        assert!(c.fix_wins("ddd"));
        assert!(!c.fix_wins("eee"));
    }

    #[test]
    fn race_fix_trailers_name_batch_members_and_red() {
        let t = super::race_trailers(7, &[11, 12], "lint,integration::batch\n  x");
        assert_eq!(
            t,
            "Landing-Batch: 7\nLanding-Members: #11, #12\nLanding-Red: lint,integration::batch x"
        );
        // Into the sign-off's own block.
        let m = super::with_trailers("Repair the batch\n\nbody\n\nSigned-off-by: A <a@b>\n", &t);
        assert!(m.contains("Signed-off-by: A <a@b>\nLanding-Batch: 7\n"), "{m}");
        assert!(m.ends_with("Landing-Red: lint,integration::batch x\n"));
        // Without one, a paragraph of its own.
        let m = super::with_trailers("Repair the batch", &t);
        assert_eq!(m, format!("Repair the batch\n\n{t}\n"));
        assert_eq!(super::decision_pair("Needs a decision: #4 and #9: they conflict"), Some((4, 9)));
        assert_eq!(super::decision_pair("fixed"), None);
    }

    #[test]
    fn leg_evidence_does_not_touch_runner_evidence() {
        use std::sync::atomic::Ordering::SeqCst;
        let runner = super::Evidence::default();
        runner.floor_red.store(true, SeqCst);
        *runner.ci_red_jobs.lock().unwrap() = vec!["job".into()];
        *runner.lint_where.lock().unwrap() = " (at a.rs:1)".into();
        // The leg's own evidence starts empty and its writes stay in it.
        let leg = super::Evidence::default();
        assert!(!leg.floor_red.load(SeqCst));
        assert!(leg.ci_red_jobs.lock().unwrap().is_empty());
        leg.floor_red.store(false, SeqCst);
        leg.real_ci_red.store(true, SeqCst);
        *leg.ci_red_jobs.lock().unwrap() = vec!["other".into()];
        *leg.service_error.lock().unwrap() = Some("down".into());
        *leg.lint_text.lock().unwrap() = "boom".into();
        assert!(runner.floor_red.load(SeqCst));
        assert!(!runner.real_ci_red.load(SeqCst));
        assert_eq!(*runner.ci_red_jobs.lock().unwrap(), vec!["job".to_string()]);
        assert!(runner.service_error.lock().unwrap().is_none());
        assert!(runner.lint_text.lock().unwrap().is_empty());
        assert_eq!(*runner.lint_where.lock().unwrap(), " (at a.rs:1)");
    }

    #[test]
    fn lint_status_plan_posts_on_a_fast_forward_green_batch() {
        let plan = super::lint_status_plan("aaa", true, Some("aaa"), None);
        assert_eq!(plan, vec!["mason/lint"]);
        // A lint that ran on an earlier commit (before a fold) is not this commit's.
        assert!(super::lint_status_plan("bbb", true, Some("aaa"), None).is_empty());
    }

    #[test]
    fn lint_status_plan_posts_nothing_on_a_merge_commit() {
        assert!(super::lint_status_plan("aaa", false, Some("aaa"), Some("aaa")).is_empty());
    }

    #[test]
    fn lint_status_plan_posts_nothing_on_a_red_lint() {
        let sha = super::lint_clean_sha(false, 3, 3, Some("aaa".into()));
        assert_eq!(sha, None);
        assert!(super::lint_status_plan("aaa", true, sha.as_deref(), None).is_empty());
    }

    #[test]
    fn lint_status_plan_posts_nothing_on_a_skipped_lint() {
        // One of three suites was not run (forced, stopped): no verdict.
        let sha = super::lint_clean_sha(true, 2, 3, Some("aaa".into()));
        assert_eq!(sha, None);
        // No lint tier at all.
        assert_eq!(super::lint_clean_sha(true, 0, 0, Some("aaa".into())), None);
        assert!(super::lint_status_plan("aaa", true, sha.as_deref(), None).is_empty());
        assert_eq!(
            super::lint_clean_sha(true, 3, 3, Some("aaa".into())).as_deref(),
            Some("aaa")
        );
    }

    #[test]
    fn windows_check_status_only_when_that_suite_ran() {
        let with = super::lint_status_plan("aaa", true, Some("aaa"), Some("aaa"));
        assert_eq!(with, vec!["mason/lint", "mason/windows-check"]);
        let without = super::lint_status_plan("aaa", true, Some("aaa"), None);
        assert!(!without.contains(&"mason/windows-check"));
        // Passed on another commit: not posted.
        let other = super::lint_status_plan("aaa", true, Some("aaa"), Some("zzz"));
        assert!(!other.contains(&"mason/windows-check"));
    }

    #[test]
    fn queue_wait_reasons_match_the_progress_notes() {
        use super::*;
        let c = |id: u64, files: &[&str]| Candidate {
            id,
            rank: id,
            ready_at: 0,
            footprint: plan::Footprint {
                files: files.iter().map(|f| f.to_string()).collect(),
                ..Default::default()
            },
            apart_from: Default::default(),
            predicted_apart: Default::default(),
            lane: plan::Lane::Rust,
            untested: false,
            passed_over: 0,
            difficult: false,
            risk: Default::default(),
            red: false,
        };
        let first = c(1, &["a.rs"]);
        let mut predicted = c(2, &["b.rs"]);
        predicted.predicted_apart.insert(1);
        let mut resolved = c(3, &["c.rs"]);
        resolved.apart_from.insert(1);
        let w = wait_reasons(&[first, predicted, resolved]);
        let text = |t: u64| w.iter().find(|x| x.task == t).map(|x| x.text.clone());
        assert_eq!(text(2).as_deref(), Some("predicted conflict with #1"));
        assert_eq!(text(3).as_deref(), Some("overlaps #1"));
        assert_eq!(text(1), None);
    }
    use mason_landing::audit::Removal;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    fn git_in(cwd: &Path, args: &[&str]) {
        mason_landing::git::run(cwd, args).unwrap_or_else(|e| panic!("{e}"));
    }

    fn commit_file(cwd: &Path, file: &str, body: &str) {
        std::fs::write(cwd.join(file), body).unwrap();
        git_in(cwd, &["add", "-A"]);
        git_in(cwd, &["commit", "-q", "-m", "edit"]);
    }

    /// A branch `task` that merged `main` and kept the lines `main` added, or not.
    fn audit_repo() -> (tempfile::TempDir, PathBuf) {
        let d = tempfile::tempdir().unwrap();
        let p = std::fs::canonicalize(d.path()).unwrap();
        git_in(&p, &["init", "-q", "-b", "main"]);
        commit_file(&p, "f.txt", "one\ntwo\nthree\n");
        git_in(&p, &["checkout", "-q", "-b", "task"]);
        commit_file(&p, "own.txt", "mine\n");
        git_in(&p, &["checkout", "-q", "main"]);
        commit_file(&p, "f.txt", "one\ntwo\nlanded_a(1, 2)\nthree\n");
        git_in(&p, &["checkout", "-q", "task"]);
        git_in(&p, &["merge", "-q", "--no-ff", "--no-commit", "main"]);
        std::fs::write(p.join("f.txt"), "one\ntwo\nthree\n").unwrap();
        git_in(&p, &["add", "-A"]);
        git_in(&p, &["commit", "-q", "-m", "merge the base"]);
        (d, p)
    }

    #[test]
    fn the_dropped_audit_is_remembered_by_resolved_tips_and_recomputed_when_they_move() {
        let (_d, p) = audit_repo();
        let dir = tempfile::tempdir().unwrap();
        let ran = AtomicUsize::new(0);
        let permit = || {
            ran.fetch_add(1, Ordering::SeqCst);
            Ok(())
        };
        let first =
            super::dropped_audited(&p, "main", "task", &[], Some(dir.path()), permit).unwrap();
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].line, "landed_a(1, 2)");
        // Same tips, reached by another name: answered without running the audit.
        let again =
            super::dropped_audited(&p, "main", "HEAD", &[], Some(dir.path()), permit).unwrap();
        assert_eq!(again, first);
        assert_eq!(ran.load(Ordering::SeqCst), 1);
        // The persisted answer is for exactly its key.
        let head = super::resolve_commit(&p, "task").unwrap();
        let base = super::resolve_commit(&p, "main").unwrap();
        let key = super::AuditKey {
            repo: p.clone(),
            head: head.clone(),
            base: base.clone(),
            removes: vec![],
        };
        assert_eq!(
            super::read_audit_file(dir.path(), &key),
            Some(first.clone())
        );
        let other = super::AuditKey {
            removes: vec![("f.txt".into(), "x".into())],
            ..key.clone()
        };
        assert_eq!(super::read_audit_file(dir.path(), &other), None);
        // Declared removals change the key, and the answer.
        let removes = [Removal {
            file: "f.txt".into(),
            line: "landed_a(1, 2)".into(),
        }];
        let r = super::dropped_audited(&p, "main", "task", &removes, None, permit).unwrap();
        assert!(r.is_empty());
        assert_eq!(ran.load(Ordering::SeqCst), 2);
        // A new head recomputes.
        commit_file(&p, "more.txt", "x\n");
        super::dropped_audited(&p, "main", "task", &[], Some(dir.path()), permit).unwrap();
        assert_eq!(ran.load(Ordering::SeqCst), 3);
        // The file now answers for the new head only.
        let old_head = super::AuditKey {
            head,
            ..key.clone()
        };
        assert_eq!(super::read_audit_file(dir.path(), &old_head), None);
        let new_head = super::AuditKey {
            head: super::resolve_commit(&p, "task").unwrap(),
            ..key
        };
        assert!(super::read_audit_file(dir.path(), &new_head).is_some());
        // A failed audit is not remembered.
        let fail = super::dropped_audited(&p, "main", "nosuchbranch", &[], None, permit);
        assert!(fail.is_err());
    }

    #[test]
    fn the_audit_gate_never_lets_more_than_its_bound_run_at_once() {
        let gate = super::Gate::new(2);
        let (now, most) = (AtomicUsize::new(0), AtomicUsize::new(0));
        std::thread::scope(|s| {
            for _ in 0..8 {
                s.spawn(|| {
                    let permit = loop {
                        if let Some(p) = gate.acquire_within(Duration::from_millis(10)) {
                            break p;
                        }
                    };
                    let n = now.fetch_add(1, Ordering::SeqCst) + 1;
                    most.fetch_max(n, Ordering::SeqCst);
                    for _ in 0..50 {
                        std::thread::yield_now();
                    }
                    now.fetch_sub(1, Ordering::SeqCst);
                    drop(permit);
                });
            }
        });
        let most = most.load(Ordering::SeqCst);
        assert!((1..=2).contains(&most), "{most} at once");
        // All permits came back.
        let a = gate.acquire_within(Duration::ZERO);
        let b = gate.acquire_within(Duration::ZERO);
        assert!(a.is_some() && b.is_some());
        assert!(gate.acquire_within(Duration::ZERO).is_none());
    }

    fn key(repo: &str, tip: &str) -> super::ConfigKey {
        (repo.into(), tip.into(), super::CONFIG_PATH.into())
    }

    #[test]
    fn the_config_text_is_kept_by_repo_and_tip_and_only_a_few_are_kept() {
        use super::{config_text_cache_get as get, config_text_cache_put as put};
        put(key("/cfgtest/a", "t1"), "one".into());
        assert_eq!(get(&key("/cfgtest/a", "t1")).as_deref(), Some("one"));
        assert_eq!(get(&key("/cfgtest/a", "t2")), None, "another tip is a miss");
        assert_eq!(
            get(&key("/cfgtest/b", "t1")),
            None,
            "another repo is a miss"
        );
        // The base moved: the new tip replaces the old one for that repo.
        put(key("/cfgtest/a", "t2"), "two".into());
        assert_eq!(get(&key("/cfgtest/a", "t1")), None);
        assert_eq!(get(&key("/cfgtest/a", "t2")).as_deref(), Some("two"));
        // Never more than the cap, however many repos come.
        for i in 0..(2 * super::CONFIG_TEXT_KEPT) {
            put(key(&format!("/cfgtest/many{i}"), "t"), "x".into());
        }
        let kept = super::CONFIG_TEXTS.lock().unwrap().len();
        assert!(kept <= super::CONFIG_TEXT_KEPT, "kept {kept}");
    }

    #[test]
    fn landing_config_text_is_cached_by_base_sha() {
        use super::{config_text_cache_get as get, config_text_cache_put as put};
        // More projects than the cache once held (8): each stays at its tip, none is evicted by
        // the others' reads, so a pass over all of them starts no git after the first.
        let n = 20;
        for i in 0..n {
            put(key(&format!("/cfgsha/{i}"), "tip"), format!("text{i}"));
        }
        for _round in 0..3 {
            for i in 0..n {
                assert_eq!(
                    get(&key(&format!("/cfgsha/{i}"), "tip")).as_deref(),
                    Some(format!("text{i}").as_str()),
                    "project {i} missed"
                );
            }
        }
        const { assert!(super::CONFIG_TEXT_KEPT >= 2 * 9) };
    }

    #[test]
    fn own_tests_are_fitted_quickest_first_up_to_the_budget() {
        let item = |name: &str, ms: u64| super::OwnItem {
            task: 1,
            suite: "alpha".into(),
            name: name.into(),
            exit: false,
            ms,
        };
        let names = |v: &[super::OwnItem]| v.iter().map(|i| i.name.clone()).collect::<Vec<_>>();
        let (run, wait) =
            super::fit_own(vec![item("slow", 500), item("quick", 100), item("mid", 400)], 500);
        assert_eq!(names(&run), ["quick", "mid"]);
        assert_eq!(names(&wait), ["slow"]);
    }

    #[test]
    fn a_batch_is_all_immune_only_when_every_task_is() {
        assert!(super::batch_all_immune(&[true, true]));
        assert!(!super::batch_all_immune(&[true, false]));
        assert!(!super::batch_all_immune(&[]));
    }

    fn lane_map() -> (mason_testing::ImpactMap, Vec<String>) {
        let e = |g: &str, v: &[&str]| (g.to_string(), v.iter().map(|s| s.to_string()).collect());
        let m = mason_testing::ImpactMap {
            entries: vec![
                e("crates/**", &["cargo-workspace", "clippy"]),
                e("scripts/exit/**", &["cargo-workspace", "exit-scripts"]),
                e("docs/**", &["cargo-workspace"]),
                e("clients/swift/**", &["swift-clients"]),
                e(
                    "clients/features.toml",
                    &["client-conformance", "swift-clients"],
                ),
                e(
                    "clients/tokens.toml",
                    &["client-conformance", "cargo-workspace", "swift-clients"],
                ),
            ],
            overrides: vec![],
        };
        let all = [
            "cargo-workspace",
            "clippy",
            "exit-scripts",
            "swift-clients",
            "client-conformance",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        (m, all)
    }

    fn lane(paths: &[&str], new: &[&str]) -> plan::Lane {
        let (m, all) = lane_map();
        let p: Vec<String> = paths.iter().map(|s| s.to_string()).collect();
        lane_of_paths(&p, &m, &all, |x| new.contains(&x))
    }

    #[test]
    fn own_new_files_with_swift_are_the_clients_lane() {
        let own = [
            "docs/stages/s1.md",
            "docs/decisions/0001-x.md",
            "scripts/exit/s1.sh",
        ];
        let mut paths = vec!["clients/swift/App.swift"];
        paths.extend(own);
        assert_eq!(lane(&paths, &own), plan::Lane::Clients);
    }

    #[test]
    fn a_features_toml_edit_with_client_code_is_the_clients_lane() {
        let paths = ["clients/swift/App.swift", "clients/features.toml"];
        assert_eq!(lane(&paths, &[]), plan::Lane::Clients);
    }

    #[test]
    fn an_edited_exit_script_tokens_or_a_crate_path_is_the_rust_lane() {
        let own = ["docs/stages/s1.md", "scripts/exit/s1.sh"];
        for extra in [
            "scripts/exit/s9.sh",
            "clients/tokens.toml",
            "crates/core/src/a.rs",
        ] {
            let mut paths = vec!["clients/swift/App.swift", extra];
            paths.extend(own);
            assert_eq!(lane(&paths, &own), plan::Lane::Rust, "{extra}");
        }
    }

    #[test]
    fn the_batch_note_lists_what_the_batch_held_back() {
        let mut rows = vec![];
        assert_eq!(held_back_note(&rows), None);
        note_held_back(
            &mut rows,
            2490,
            "deferred",
            "PROCESSING_DESCRIPTION.md",
            &[2472],
        );
        note_held_back(&mut rows, 5, "ejected", "a.rs", &[]);
        note_held_back(
            &mut rows,
            2490,
            "deferred",
            "PROCESSING_DESCRIPTION.md",
            &[2472],
        );
        assert_eq!(rows.len(), 2);
        let n = held_back_note(&rows).unwrap();
        assert!(n.contains(
            "deferred to the next batch: #2490 (conflicts with #2472 in PROCESSING_DESCRIPTION.md)"
        ));
        assert!(n.contains("sent back for a conflict: #5 (a.rs)"));
    }

    #[test]
    fn a_cancelled_ci_run_is_no_verdict() {
        assert!(cancelled_summary("run was Cancelled"));
        assert!(!cancelled_summary("trd failed"));
    }

    #[test]
    fn footprint_marks_a_list_file_and_a_deleted_one() {
        let lists = vec!["crates/*/src/lib.rs".to_string()];
        let numstat = "3\t0\tcrates/a/src/lib.rs\n1\t9\tcrates/b/src/lib.rs\n5\t5\tdocs/x.md\n";
        let (l, solo) = list_marks_in(numstat, &lists, &|f| {
            if f.contains("/b/") {
                10
            } else {
                50
            }
        });
        assert_eq!(l.len(), 2);
        assert!(l.contains("crates/a/src/lib.rs") && l.contains("crates/b/src/lib.rs"));
        assert!(solo, "9 of 10 lines removed");
        // Only additions: marked, not solo.
        let (l, solo) = list_marks_in("3\t0\tcrates/a/src/lib.rs\n", &lists, &|_| 50);
        assert_eq!((l.len(), solo), (1, false));
        // An empty configuration changes nothing.
        let (l, solo) = list_marks_in(numstat, &[], &|_| 10);
        assert!(l.is_empty() && !solo);
    }

    #[test]
    fn test_names_come_from_added_test_functions() {
        let diff = "+++ b/a.rs\n+    #[test]\n+    fn load_warning_clears() {\n+        helper();\n+    }\n+    fn helper() {}\n+    func testSwift() {}\n";
        let n = test_names_in(diff);
        assert!(n.contains("load_warning_clears") && n.contains("testSwift"));
        assert!(!n.contains("helper"));
    }

    use super::*;

    #[test]
    fn not_run_only_needs_every_name_unstarted() {
        let mut f = std::collections::BTreeMap::new();
        f.insert(
            "exit-scripts-landing".to_string(),
            vec![
                "s1 (not run: out of time; run the check again to continue)".to_string(),
                "NOT RUN s2 (killed)".to_string(),
            ],
        );
        assert!(not_run_only(&f));
        f.get_mut("exit-scripts-landing")
            .unwrap()
            .push("s3".to_string());
        assert!(!not_run_only(&f));
        assert!(!not_run_only(&Default::default()));
    }

    fn red_with(notes: &[&str], failing: &[&str]) -> crate::suites::OverRun {
        let mut r = crate::suites::OverRun {
            green: false,
            ..Default::default()
        };
        r.failed.insert("test-gui".to_string());
        r.notes = notes.iter().map(|s| s.to_string()).collect();
        if !failing.is_empty() {
            r.failing.insert(
                "test-gui".to_string(),
                failing.iter().map(|s| s.to_string()).collect(),
            );
        }
        r
    }

    #[test]
    fn environment_waits_are_counted_per_base_and_reset_by_a_new_base() {
        let p = "env-wait-count-test";
        assert_eq!(env_wait_count(p, "a"), 1);
        assert_eq!(env_wait_count(p, "a"), 2);
        assert_eq!(env_wait_count(p, "a"), 3);
        assert!(env_wait_count(p, "a") > ENV_WAIT_CAP);
        assert_eq!(env_wait_count(p, "b"), 1, "a new base starts again");
        assert_eq!(
            env_wait_count(p, "a"),
            1,
            "the old base's count was dropped"
        );
    }

    #[test]
    fn a_build_failure_with_no_test_and_no_compile_error_is_the_machines() {
        let env = red_with(
            &["test-gui: CompileAssetCatalogVariant x\n** TEST BUILD FAILED **"],
            &[],
        );
        assert!(env_build_red(&env));
        // A compile error in a source file is the change's, whatever else the log says.
        let own = red_with(
            &["test-gui: Foo.swift:3:4: error: cannot find x\n** TEST BUILD FAILED **"],
            &[],
        );
        assert!(!env_build_red(&own));
        // A named failing test, a green run and a red with no build failure are not it.
        assert!(!env_build_red(&red_with(
            &["** TEST BUILD FAILED **"],
            &["t"]
        )));
        assert!(!env_build_red(&red_with(&["test-gui: not ok 1 - t"], &[])));
        let mut green = red_with(&["** TEST BUILD FAILED **"], &[]);
        green.green = true;
        assert!(!env_build_red(&green));
    }

    #[test]
    fn base_fix_body_names_the_failing_test_its_panic_and_the_log() {
        use mason_core::State;
        let mut failing = std::collections::BTreeMap::new();
        failing.insert(
            "cargo-workspace".to_string(),
            vec!["a::a_request_behind".to_string()],
        );
        let notes = vec![
            "cargo-workspace: red".to_string(),
            "thread 'a::a_request_behind' panicked at properties.rs:9: boom".to_string(),
        ];
        let tasks = vec![(1363, "Fix a::a_request_behind".to_string(), State::Testing)];
        let b = base_fix_body(
            "batch #1010 is red",
            1010,
            "abc123",
            &failing,
            &notes,
            Path::new("/logs/batches/1010"),
            &tasks,
        );
        assert!(b.contains("- a::a_request_behind (suite cargo-workspace)"));
        assert!(b.contains("panicked at properties.rs:9: boom"));
        assert!(b.contains("abc123") && b.contains("#1010"));
        assert!(b.contains("#1363") && b.contains("/logs/batches/1010"));
    }

    #[test]
    fn an_open_task_naming_every_failing_test_is_the_fix() {
        use mason_core::State;
        let tasks = vec![
            (1, "Fix a::t_one and a::t_two".to_string(), State::Testing),
            (2, "Fix a::t_three".to_string(), State::Landed),
        ];
        let n = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            open_fix_covering(&tasks, &n(&["a::t_one", "a::t_two"])),
            Some(1)
        );
        assert_eq!(open_fix_covering(&tasks, &n(&["a::t_one", "a::t_x"])), None);
        assert_eq!(open_fix_covering(&tasks, &n(&["a::t_three"])), None);
        assert_eq!(open_fix_covering(&tasks, &[]), None);
    }

    #[test]
    fn a_bare_word_failing_name_covers_no_task_title() {
        use mason_core::State;
        let tasks = vec![(
            1,
            "Landing: a landing config the build cannot read".to_string(),
            State::Testing,
        )];
        let n = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(open_fix_covering(&tasks, &n(&["build"])), None);
        assert_eq!(open_fix_covering(&tasks, &n(&["landing"])), None);
    }

    #[test]
    fn a_full_test_path_in_a_title_still_covers_it() {
        use mason_core::State;
        let tasks = vec![(
            7,
            "Fix landing::tests::it_works (red)".to_string(),
            State::Testing,
        )];
        let n = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            open_fix_covering(&tasks, &n(&["landing::tests::it_works"])),
            Some(7)
        );
        assert_eq!(
            open_fix_covering(&tasks, &n(&["landing::tests::it_work"])),
            None
        );
    }

    #[test]
    fn an_exit_script_id_matches_only_as_a_whole_word() {
        use mason_core::State;
        let tasks = vec![(3, "Repair s123 and s45".to_string(), State::Testing)];
        let n = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(open_fix_covering(&tasks, &n(&["s123"])), Some(3));
        assert_eq!(open_fix_covering(&tasks, &n(&["s12"])), None);
        assert_eq!(open_fix_covering(&tasks, &n(&["s45"])), Some(3));
    }

    #[test]
    fn lint_parsers_read_coloured_output_and_rustfmt_diffs() {
        let out = "\x1b[1m\x1b[91merror\x1b[0m: x\n  \x1b[1m\x1b[94m--> \x1b[0mcrates/a/b.rs:969:42\nDiff in c/d.rs:3:\n";
        assert_eq!(lint_files(out, &[]), vec!["crates/a/b.rs", "c/d.rs"]);
        assert_eq!(lint_places(out), " (at crates/a/b.rs:969, c/d.rs:3)");
    }

    #[test]
    fn a_registry_download_failure_is_environmental_not_a_lint_red() {
        let net = "error: failed to load source for dependency `base64`\nCaused by: download of config.json failed";
        assert!(env_lint_failure(net, &[]));
        let real = "error: unused\n --> crates/a/src/b.rs:3:1\n download of config.json failed";
        assert!(!env_lint_failure(real, &["crates/a/src/b.rs".to_string()]));
        assert!(!env_lint_failure("error: unused variable", &[]));
    }

    #[test]
    fn lint_files_reads_guard_lines_only_for_files_in_the_diff() {
        let known = vec!["scripts/exit/s960.sh".to_string(), "a/b.sh".to_string()];
        let out = "scripts/exit/s960.sh: runs swift without testing MASON_SKIP_SWIFT\n\
                   a/b.sh:12: bad thing\n\
                   scripts/other.sh: not in the diff\n\
                   note: something happened\n";
        assert_eq!(
            lint_files(out, &known),
            vec!["scripts/exit/s960.sh", "a/b.sh"]
        );
        assert!(lint_files("scripts/other.sh: x\nnote: y\n", &known).is_empty());
        assert!(lint_files(out, &[]).is_empty());
    }

    fn blame_tasks(files: &[&str], diffs: &[(u64, &str)]) -> Vec<u64> {
        let active: Vec<BatchTask> = diffs
            .iter()
            .map(|(id, _)| BatchTask {
                id: *id,
                branch: format!("b{id}"),
                head: String::new(),
                removes: vec![],
            })
            .collect();
        let fps: HashMap<u64, Footprint> = diffs
            .iter()
            .map(|(id, f)| (*id, Footprint::new([*f], [])))
            .collect();
        let files: Vec<String> = files.iter().map(|s| s.to_string()).collect();
        blame_by_files(&files, &active, &fps)
    }

    #[test]
    fn lint_blame_matches_absolute_runner_and_node_paths() {
        let diffs = [(1, "crates/x/src/lib.rs"), (2, "crates/x/src/a.rs")];
        let known: Vec<String> = diffs.iter().map(|(_, f)| f.to_string()).collect();
        let clippy = "error: x\n  --> /home/runner/work/mason/mason/crates/x/src/lib.rs:25:1\n";
        let files = lint_files(clippy, &known);
        assert_eq!(files, vec!["crates/x/src/lib.rs"]);
        assert_eq!(
            blame_tasks(
                &["/home/runner/work/mason/mason/crates/x/src/lib.rs"],
                &diffs
            ),
            vec![1]
        );

        let node =
            "  --> /Volumes/rp/mn/node/work/abc/mason/mason-slot-5/crates/x/src/lib.rs:7:3\n";
        assert_eq!(lint_files(node, &known), vec!["crates/x/src/lib.rs"]);
        let node_path = "/Volumes/rp/mn/node/work/abc/mason/mason-slot-5/crates/x/src/lib.rs";
        assert_eq!(blame_tasks(&[node_path], &diffs), vec![1]);

        let fmt = "Diff in /home/runner/work/mason/mason/crates/x/src/a.rs at line 3:\n";
        assert_eq!(lint_files(fmt, &known), vec!["crates/x/src/a.rs"]);
        // With no known paths the printed path is kept, and blame still finds the task.
        let raw = lint_files(fmt, &[]);
        assert_eq!(raw, vec!["/home/runner/work/mason/mason/crates/x/src/a.rs"]);
        assert_eq!(blame_tasks(&[raw[0].as_str()], &diffs), vec![2]);

        // A guard line with an absolute path is read when the file is in the diff.
        let guard = "/home/runner/work/mason/mason/crates/x/src/a.rs:4: bad\n";
        assert_eq!(lint_files(guard, &known), vec!["crates/x/src/a.rs"]);
    }

    #[test]
    fn lint_blame_matches_whole_path_components_only() {
        let diffs = [(1, "crates/x/src/lib.rs")];
        // A longer name that merely ends in the same letters is another file.
        assert!(blame_tasks(&["crates/x/src/xlib.rs"], &diffs).is_empty());
        assert!(blame_tasks(&["/w/crates/x/src/xlib.rs"], &diffs).is_empty());
        assert!(
            lint_files(
                "--> /w/crates/x/src/xlib.rs:1:1\n",
                &["crates/x/src/lib.rs".into()]
            ) == vec!["/w/crates/x/src/xlib.rs"]
        );
        // A lint path shorter than the diff path (crate-relative) does not match.
        assert!(blame_tasks(&["src/lib.rs"], &diffs).is_empty());
        // A different directory prefix on a shared tail is a different file...
        assert!(blame_tasks(&["crates/y/src/lib.rs"], &diffs).is_empty());
        // A relative path is repo-relative already: no prefix is stripped from it, so a
        // nested file never blames a change to the top-level one.
        assert!(blame_tasks(&["other/crates/x/src/lib.rs"], &diffs).is_empty());
        assert!(blame_tasks(&["crates/a/Cargo.toml"], &[(2, "Cargo.toml")]).is_empty());
        assert_eq!(
            blame_tasks(&["/w/Cargo.toml"], &[(2, "Cargo.toml")]),
            vec![2]
        );
        // Relative paths work as before, with or without `./`.
        assert_eq!(blame_tasks(&["crates/x/src/lib.rs"], &diffs), vec![1]);
        assert_eq!(blame_tasks(&["./crates/x/src/lib.rs"], &diffs), vec![1]);
    }

    #[test]
    fn a_file_far_from_the_end_is_found_in_the_full_output() {
        let mut out = String::from("\x1b[94m--> \x1b[0mfar/away.rs:1:2\n");
        for i in 0..100 {
            out.push_str(&format!("note {i}\n"));
        }
        assert_eq!(lint_files(&out, &[]), vec!["far/away.rs"]);
        assert!(lint_files(&crate::jobs::tail(&out, 40), &[]).is_empty());
    }

    #[test]
    fn lint_places_names_the_files_and_lines_of_clippy_and_rustfmt() {
        let out = "warning: x\n  --> crates/store/src/lib.rs:1527:9\n   |\nDiff in /w/crates/a.rs at line 12:\n  --> crates/store/src/lib.rs:1527:9\n";
        assert_eq!(
            lint_places(out),
            " (at crates/store/src/lib.rs:1527, /w/crates/a.rs:12)"
        );
        assert_eq!(lint_places("all fine"), "");
    }

    #[test]
    fn the_jobs_summary_names_states_with_jobs_and_keeps_failed_visible() {
        let mut j = CiJobCounts::default();
        j.add("macOS build", "in_progress", None);
        j.add("a", "queued", None);
        j.add("b", "queued", None);
        j.add("c", "completed", Some("success"));
        j.add("d", "completed", Some("failure"));
        assert_eq!(
            jobs_summary(&j),
            "5 jobs: 2 queued, 1 running (macOS build), 1 passed, 1 failed"
        );
        assert_eq!(jobs_summary(&CiJobCounts::default()), "0 jobs");
    }

    /// A task first submitted before the daemon started has a `ready_at` before the
    /// daemon's start, so a restart does not make it wait out the window again.
    #[test]
    fn a_requeued_task_counts_its_window_from_its_first_submission() {
        let window = Duration::from_secs(3600);
        let clock = (1u64 << 32) + 5; // the new daemon is five seconds old
        let cand = |age_s: u64| plan::Candidate {
            id: 1,
            rank: 0,
            ready_at: clock.saturating_sub(age_s),
            footprint: Footprint::default(),
            apart_from: Default::default(),
            predicted_apart: Default::default(),
            lane: Default::default(),
            untested: false,
            passed_over: 0,
            difficult: false,
            risk: Default::default(),
            red: false,
        };
        assert!(matches!(
            plan::form_batch(&[cand(4000)], clock, window, 0, 1),
            Formation::Form(_)
        ));
        assert!(matches!(
            plan::form_batch(&[cand(0)], clock, window, 0, 1),
            Formation::Wait(_)
        ));
    }

    #[test]
    fn a_hold_takes_runner_units_for_a_github_suite_and_local_slots_for_the_rest() {
        use crate::remote::units_for;
        use std::collections::BTreeMap;
        // The cargo workspace goes to GitHub sharded 3 ways (3 units); lint runs here and takes
        // one `compile`: the hold is both, and no `test-suite`.
        let lint = crate::sched::needs_of(&BTreeMap::from([("compile".to_string(), 1)]), None);
        let needs = hold_needs(lint, units_for("ubuntu-latest", 3));
        assert_eq!(
            needs.amounts,
            BTreeMap::from([("compile".to_string(), 1), ("gha".to_string(), 3)])
        );
        assert!(!needs.amounts.contains_key("test-suite"));
    }

    #[test]
    fn a_branch_held_by_a_git_lock_is_deleted_on_a_later_pass() {
        fn g(dir: &Path, args: &[&str]) {
            let o = std::process::Command::new("git")
                .args(["-c", "user.name=t", "-c", "user.email=t@t"])
                .args(args)
                .current_dir(dir)
                .output()
                .unwrap();
            assert!(
                o.status.success(),
                "{args:?}: {}",
                String::from_utf8_lossy(&o.stderr)
            );
        }
        let t = tempfile::tempdir().unwrap();
        let repo = t.path().join("repo");
        let wt = t.path().join("wt");
        std::fs::create_dir(&repo).unwrap();
        g(&repo, &["init", "-q", "-b", "main"]);
        g(&repo, &["commit", "-q", "--allow-empty", "-m", "x"]);
        g(&repo, &["branch", "mason/int/p/b1"]);
        g(&repo, &["branch", "mason/int/p/b2"]);
        g(
            &repo,
            &[
                "worktree",
                "add",
                "-q",
                wt.to_str().unwrap(),
                "mason/int/p/b1",
            ],
        );
        let lock = repo.join(".git/worktrees/wt/index.lock");
        std::fs::write(&lock, "").unwrap();
        // b2 belongs to a running batch: it is not in the finished list.
        let finished = vec!["mason/int/p/b1".to_string()];
        delete_branches(&repo, &finished);
        let list = |d: &Path| git::run(d, &["branch", "--list", "mason/int/*"]).unwrap();
        assert!(list(&repo).contains("mason/int/p/b1"));
        std::fs::remove_file(&lock).unwrap();
        delete_branches(&repo, &finished);
        let left = list(&repo);
        assert!(!left.contains("b1"), "{left}");
        assert!(left.contains("b2"), "{left}");
    }

    #[test]
    fn only_the_finished_batches_branches_that_exist_are_left_for_the_locked_pass() {
        fn g(dir: &Path, args: &[&str]) {
            let o = std::process::Command::new("git")
                .args(["-c", "user.name=t", "-c", "user.email=t@t"])
                .args(args)
                .current_dir(dir)
                .output()
                .unwrap();
            assert!(o.status.success(), "{args:?}");
        }
        let t = tempfile::tempdir().unwrap();
        let repo = t.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        g(&repo, &["init", "-q", "-b", "main"]);
        g(&repo, &["commit", "-q", "--allow-empty", "-m", "x"]);
        let names = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let finished = names(&["mason/int/p/b1", "mason/int/p/b2", "mason/int/p/b3"]);
        assert!(
            existing_branches(&repo, finished.clone()).is_empty(),
            "none exist: nothing for the locked pass"
        );
        g(&repo, &["branch", "mason/int/p/b2"]);
        g(&repo, &["branch", "mason/int/p/b9"]);
        assert_eq!(
            existing_branches(&repo, finished),
            names(&["mason/int/p/b2"]),
            "a changed set of branches is seen; one that is not finished is left out"
        );
    }

    #[test]
    fn a_focused_verdict_reads_as_a_red_of_the_named_jobs_and_infrastructure_stays_marked() {
        use mason_adapter_api::service::{FocusVerdict as F, JobFailure};
        let job = |n: &str, infra: Option<&str>| JobFailure {
            workflow: "ci".into(),
            job: n.into(),
            infra: infra.map(String::from),
            log: None,
            url: None,
        };
        let focus = vec!["star tests".to_string()];
        assert_eq!(focus_state(F::Green, &focus), (CiState::Green, vec![]));
        assert_eq!(focus_state(F::Pending(vec![]), &focus).0, CiState::Pending);
        let (st, _) = focus_state(F::Red(vec![job("star tests", None)]), &focus);
        let CiState::Red { failed, jobs, .. } = st else {
            panic!("not red")
        };
        assert_eq!(failed, vec!["star tests".to_string()]);
        assert!(jobs.iter().all(|j| j.infra.is_none()));
        // No answer: red in form, every job infrastructure, so it is never blamed on a task.
        let (st, _) = focus_state(
            F::NotVerified(vec![job("star tests", Some("cancelled"))]),
            &focus,
        );
        let CiState::Red { jobs, .. } = st else {
            panic!("not red")
        };
        assert!(!jobs.is_empty() && jobs.iter().all(|j| j.infra.is_some()));
    }

    #[test]
    fn the_focus_is_cleared_however_the_search_ends() {
        let m: Mutex<Option<Vec<String>>> = Mutex::new(None);
        {
            let _g = FocusGuard::set(&m, Some(vec!["a".into()]));
            assert_eq!(*m.lock().unwrap(), Some(vec!["a".to_string()]));
        }
        assert_eq!(*m.lock().unwrap(), None);
    }

    #[test]
    fn the_coverage_map_names_the_files_a_failing_test_runs() {
        let mut map = crate::covmap::CoverageMap::new("c0", 1);
        let bin = crate::covmap::bin_id("pkg", "lib", "pkg");
        let fns = |f: &[&str]| -> BTreeSet<String> {
            f.iter().map(|n| crate::covmap::fn_key(n, "go")).collect()
        };
        map.insert_test(
            &bin,
            "paint::tests::draws",
            &fns(&["src/paint.rs"]),
            &BTreeSet::new(),
        );
        map.insert_test(
            &bin,
            "other::tests::skips",
            &fns(&["src/other.rs"]),
            &BTreeSet::new(),
        );
        let files = covered_files_of(&map, &["draws".to_string()]);
        assert_eq!(files, BTreeSet::from(["src/paint.rs".to_string()]));
        assert!(covered_files_of(&map, &["unknown".to_string()]).is_empty());
    }
}

/// The fix task of the freeze `project` holds, if any.
fn freeze_fix_of(store: &mason_store::Store, project: &str) -> Option<u64> {
    store
        .freezes()
        .ok()?
        .into_iter()
        .find(|f| f.project == project)?
        .fix_task
}

/// A batch's red is kept for the same base and heads, except while a freeze names a fix task
/// (#2918): that task's batch gets a fresh verdict, never a stale "red on the base alone".
pub fn red_reusable(freeze_fix: Option<u64>) -> bool {
    freeze_fix.is_none()
}

/// A failed check that only a Windows host reproduces cannot be read on this host (#2918).
pub fn host_bound_elsewhere<'a>(names: impl IntoIterator<Item = &'a String>) -> bool {
    !cfg!(windows) && names.into_iter().any(|n| n.to_lowercase().contains("windows"))
}

/// The fix rung has a red to repair only when some check failed.
pub fn fix_rung_applies(vr: &crate::suites::OverRun) -> bool {
    !vr.green && !vr.failed.is_empty()
}

/// The note when the batch holds the freeze's fix task: it is judged by its own head.
fn base_fix_not_blamed(why: &str) -> String {
    format!("the base-fix task is judged on its own head, not failed for the base's red ({why})")
}

/// Why a batch red on the base alone failed: the failing checks by name, then the evidence.
fn base_red_why(batch_id: u64, vr: &crate::suites::OverRun, evidence: &str) -> String {
    format!(
        "batch #{batch_id}: the failing checks are red on the base alone: {}; evidence: {evidence}",
        red_check_names(vr)
    )
}

/// The failing checks of a red run as `suite/test`, plus any failed suite with no named test.
/// The batch note when the failing checks are the base's own and the batch goes on (#3020).
fn base_excused_note(batch_id: u64, vr: &crate::suites::OverRun, why: &str) -> String {
    format!(
        "batch #{batch_id}: {} excused as the base's own (the same failure on the base alone); the base fix is filed; {why}",
        red_check_names(vr)
    )
}

fn red_check_names(vr: &crate::suites::OverRun) -> String {
    let mut v: Vec<String> = vr
        .failing
        .iter()
        .flat_map(|(s, ts)| ts.iter().map(move |t| format!("{s}/{t}")))
        .collect();
    for s in &vr.failed {
        if vr.failing.get(s).is_none_or(Vec::is_empty) {
            v.push(s.clone());
        }
    }
    v.join(", ")
}

/// s2891 (decision 2644): a red-on-base failure names its checks, so the owner can tell what to fix.
#[cfg(test)]
mod base_red_names_tests {
    #[test]
    fn a_red_on_base_failure_names_each_failing_check_and_keeps_the_evidence() {
        let mut vr = crate::suites::OverRun::default();
        vr.failed.insert("integration".to_string());
        vr.failed.insert("lint".to_string());
        vr.failing.insert(
            "integration".to_string(),
            vec!["known_red".to_string(), "other".to_string()],
        );
        let why = super::base_red_why(7, &vr, "run b7-r1-bis1");
        assert!(
            why.starts_with("batch #7: the failing checks are red on the base alone"),
            "{why}"
        );
        assert!(why.contains("integration/known_red"), "{why}");
        assert!(why.contains("integration/other"), "{why}");
        assert!(why.contains("lint"), "{why}");
        assert!(why.ends_with("evidence: run b7-r1-bis1"), "{why}");
        assert_eq!(
            super::red_check_names(&vr),
            "integration/known_red, integration/other, lint"
        );
    }
}

/// Batch #1601 (2026-12-15): a base red written for a lint red that the base alone did not
/// show. A base red needs a finished, red, matching run of the base alone.
#[cfg(test)]
mod base_red_verdict_tests {
    #[test]
    fn the_same_error_matches_at_shifted_line_numbers() {
        assert_eq!(
            super::normalize_error(
                "Diff in /home/runner/work/mason/mason/crates/daemon/tests/it/main.rs:337:"
            ),
            super::normalize_error("Diff in /Users/x/mason/crates/daemon/tests/it/main.rs:355:"),
        );
        assert_ne!(
            super::normalize_error("Diff in /a/it/main.rs:337:"),
            super::normalize_error("Diff in /a/it/other.rs:337:"),
        );
    }

    use super::*;

    const HTTP: &str = "Error writing files: failed to resolve mod `http`: file for module found at both \"/home/runner/work/mason/mason/crates/daemon/src/http.rs\" and \"/home/runner/work/mason/mason/crates/daemon/src/http/mod.rs\"";

    /// The note the lint tier writes for a red lint, with `output` as the tail of its log.
    fn lint_note(output: &str) -> Vec<String> {
        vec![format!(
            "lint: the batch is not lint clean (on GitHub Actions)\nworkflows parse ok\n{output}"
        )]
    }

    fn red_lint(output: &str) -> RedShape {
        RedShape {
            failed: BTreeSet::from(["lint".to_string()]),
            failing: BTreeMap::new(),
            errors: suite_error(&lint_note(output), "lint")
                .map(|e| ("lint".to_string(), e))
                .into_iter()
                .collect(),
        }
    }

    fn run(prefix: &str, red: RedShape, green: bool, finished: bool) -> BaseRun {
        BaseRun {
            subset: vec![],
            prefix: prefix.into(),
            run_ids: vec!["49607536258".into()],
            cached: false,
            green,
            finished,
            red,
        }
    }

    #[test]
    fn the_first_error_line_is_the_error_not_the_header_and_paths_are_cut() {
        let a = suite_error(&lint_note(HTTP), "lint").unwrap();
        let on_this_mac = HTTP.replace("/home/runner/work/mason/mason", "/Users/x/wt/mason");
        let b = suite_error(&lint_note(&on_this_mac), "lint").unwrap();
        assert!(a.starts_with("Error writing files"), "{a}");
        assert_eq!(a, b);
        assert!(suite_error(&lint_note(HTTP), "clippy").is_none());
    }

    #[test]
    fn a_clean_log_has_no_error_line_so_it_is_the_last_line_of_the_output() {
        let green = "    Checking tokio-rustls v0.26.4\n    Finished `dev` profile\nthe clients are in parity";
        assert_eq!(
            suite_error(&lint_note(green), "lint").as_deref(),
            Some("the clients are in parity")
        );
    }

    const NOTE: &str = "narrowed to 28 test groups (-p mason-daemon --test daemon_threads) over the batch's 8 changed file(s); the filtered pick is split across runners: estimated 37 min, over 15";

    #[test]
    fn a_still_red_detail_names_the_failures_not_the_progress_bar() {
        let failed = BTreeSet::from(["cargo-workspace".to_string()]);
        let failing = BTreeMap::from([(
            "cargo-workspace".to_string(),
            vec!["a::b".to_string(), "c::d".to_string()],
        )]);
        let notes = vec![
            "cargo-workspace:     Building [==>   ] 1/488: axum\r    Building [=====>  ] 305/488: axum, mason-onboard"
                .to_string(),
            "    Building [=======>] 306/488: x".to_string(),
            "error[E0425]: cannot find value `x`".to_string(),
        ];
        let d = still_red_detail(&failed, &failing, &notes);
        assert!(!d.contains("Building ["), "{d}");
        assert!(d.contains("cargo-workspace: a::b, c::d"), "{d}");
        assert!(d.contains("error[E0425]"), "{d}");
    }

    #[test]
    fn suite_error_skips_the_lint_notes_on_checks_left_out() {
        let notes = vec![
            "lint: fmt: no Rust in this batch, no cargo lint run".to_string(),
            "lint: clippy: already green on this tree by a whole run (r1), not run again"
                .to_string(),
            "lint: the batch is not lint clean\nerror: the base is red".to_string(),
        ];
        assert_eq!(
            suite_error(&notes, "lint").as_deref(),
            Some("error: the base is red")
        );
        // Only credit notes: nothing of the suite's own output.
        assert_eq!(suite_error(&notes[..2], "lint"), None);
    }

    #[test]
    fn suite_error_skips_the_selection_note_and_finds_no_error() {
        let notes = vec![format!("cargo-workspace: {NOTE}")];
        assert_eq!(suite_error(&notes, "cargo-workspace"), None);
        let notes = vec![format!(
            "cargo-workspace: {NOTE}\nerror[E0425]: cannot find value"
        )];
        assert!(suite_error(&notes, "cargo-workspace")
            .unwrap()
            .starts_with("error[E0425]"));
    }

    #[test]
    fn a_batch_red_with_only_a_selection_note_is_not_a_different_first_error() {
        let suite = "cargo-workspace".to_string();
        let notes = vec![format!("{suite}: {NOTE}")];
        let batch = RedShape {
            failed: BTreeSet::from([suite.clone()]),
            failing: BTreeMap::new(),
            errors: suite_error(&notes, &suite)
                .map(|e| (suite.clone(), e))
                .into_iter()
                .collect(),
        };
        let base = RedShape {
            failed: BTreeSet::from([suite.clone()]),
            failing: BTreeMap::new(),
            errors: BTreeMap::from([(suite.clone(), "error: boom".to_string())]),
        };
        let why = matches_batch_red(&batch, &base).unwrap_err();
        assert!(!why.contains("different first error"), "{why}");
        assert!(why.contains("names no test or error"), "{why}");
    }

    #[test]
    fn a_base_that_is_green_proves_nothing_against_the_batch() {
        let batch = red_lint(HTTP);
        let base = run("b1601-r1-bis2", RedShape::default(), true, true);
        let why = base_proof(&batch, &[base]).unwrap_err();
        assert!(why.contains("green on the base alone"), "{why}");
        assert!(why.contains("49607536258"), "{why}");
    }

    #[test]
    fn a_base_run_that_never_finished_proves_nothing() {
        let batch = red_lint(HTTP);
        let cut = run("b1601-r1-bis2", batch.clone(), false, false);
        assert!(base_proof(&batch, &[cut])
            .unwrap_err()
            .contains("did not finish"));
        assert!(base_proof(&batch, &[]).unwrap_err().contains("no run"));
    }

    #[test]
    fn the_base_red_with_another_error_is_not_the_batchs_red() {
        let batch = red_lint(HTTP);
        // What the lint suite's pattern made of a clean run (#1601): red, "proved nothing".
        let base = run(
            "b1601-r1-bis2",
            red_lint("    Checking rcgen v0.12.1\nthe clients are in parity"),
            false,
            true,
        );
        let why = base_proof(&batch, &[base]).unwrap_err();
        assert!(why.contains("different first error"), "{why}");
        // A run that named no error at all cannot be the same red either.
        let mut blank = red_lint("");
        blank.errors.clear();
        let none = run("b1601-r1-bis2", blank, false, true);
        assert!(base_proof(&batch, &[none]).is_err());
    }

    #[test]
    fn the_same_error_on_the_base_alone_is_a_base_red_with_its_evidence() {
        let batch = red_lint(HTTP);
        let base = run("b1600-r1-bis2", red_lint(HTTP), false, true);
        let ev = base_proof(&batch, &[base]).unwrap();
        assert!(ev.contains("b1600-r1-bis2"), "{ev}");
        assert!(ev.contains("49607536258"), "{ev}");
        assert!(ev.contains("Error writing files"), "{ev}");
    }

    #[test]
    fn named_tests_must_all_fail_on_the_base_too() {
        let tests = |s: &str, t: &[&str]| {
            BTreeMap::from([(s.to_string(), t.iter().map(|x| x.to_string()).collect())])
        };
        let shape = |t: &[&str]| RedShape {
            failed: BTreeSet::from(["unit".to_string()]),
            failing: tests("unit", t),
            errors: BTreeMap::new(),
        };
        let batch = shape(&["a", "b"]);
        let same = run("p", shape(&["a", "b", "c"]), false, true);
        assert!(base_proof(&batch, &[same]).is_ok());
        let other = run("p", shape(&["a", "c"]), false, true);
        let why = base_proof(&batch, &[other]).unwrap_err();
        assert!(why.contains("`b`"), "{why}");
        // The suite is not even red there.
        let elsewhere = run(
            "p",
            RedShape {
                failed: BTreeSet::from(["other".to_string()]),
                ..Default::default()
            },
            false,
            true,
        );
        assert!(base_proof(&batch, &[elsewhere]).is_err());
    }

    #[test]
    fn a_run_with_members_is_never_the_bases_evidence() {
        let batch = red_lint(HTTP);
        let mut with_member = run("b1601-r1-bis1", red_lint(HTTP), false, true);
        with_member.subset = vec![2420];
        assert!(base_proof(&batch, &[with_member])
            .unwrap_err()
            .contains("no run of the failing suites on the base alone"));
    }

    #[test]
    fn only_a_run_with_the_batchs_own_red_reproduces_it() {
        let batch = red_lint(HTTP);
        assert!(matches_batch_red(&batch, &red_lint(HTTP)).is_ok());
        let other = red_lint("error: something else entirely");
        assert!(matches_batch_red(&batch, &other).is_err());
        assert!(matches_batch_red(&RedShape::default(), &batch).is_err());
    }

    #[test]
    fn the_latest_finished_run_of_the_base_decides() {
        let batch = red_lint(HTTP);
        let red = run("early", red_lint(HTTP), false, true);
        let green = run("late", RedShape::default(), true, true);
        assert!(base_proof(&batch, &[red.clone(), green]).is_err());
        // A later run that was cut off does not undo a finished red one.
        let cut = run("cut", red_lint(HTTP), false, false);
        assert!(base_proof(&batch, &[red, cut]).is_ok());
    }

    #[test]
    fn run_ids_are_read_from_the_remote_files_of_the_prefix_only() {
        let d = tempfile::tempdir().unwrap();
        let w = |n: &str, id: &str| {
            std::fs::write(d.path().join(n), format!("ref=x\nrun_id={id}\nurl=u\n")).unwrap();
        };
        w("b9-r1-bis2-lint-lint0.remote", "111");
        w("b9-r1-bis2-0-u-lint.remote", "222");
        w("b9-r1-bis20-lint-lint0.remote", "333");
        w("b9-r1-bis1-lint-lint0.remote", "444");
        assert_eq!(run_ids_of(d.path(), "b9-r1-bis2"), vec!["111", "222"]);
    }
}

#[cfg(test)]
mod blame_by_cause_tests {
    use super::*;

    fn e0063(field: &str, ty: &str, place: &str) -> String {
        format!(
            "error[E0063]: missing field `{field}` in initializer of `{ty}`\n    --> {place}\n     |\n13   |     Task {{\n     |     ^^^^ missing `{field}`\n\nerror: could not compile `mason-daemon`\n"
        )
    }

    fn adds_field(file: &str, ty: &str, field: &str) -> String {
        format!(
            "diff --git a/{file} b/{file}\n--- a/{file}\n+++ b/{file}\n@@ -10,3 +10,4 @@ pub struct {ty} {{\n     pub id: u64,\n+    pub {field}: String,\n     pub name: String,\n }}\n"
        )
    }

    fn edits(file: &str) -> String {
        format!(
            "diff --git a/{file} b/{file}\n--- a/{file}\n+++ b/{file}\n@@ -1,3 +1,3 @@ fn other() {{\n-    let x = 1;\n+    let x = 2;\n"
        )
    }

    #[test]
    fn blame_by_cause_names_the_task_that_added_the_field_not_the_one_editing_the_file() {
        let out = e0063(
            "approved_text",
            "mason_core::Task",
            "crates/daemon/src/diagcause.rs:2813:9",
        );
        let diffs = vec![
            (2514, edits("crates/daemon/src/diagcause.rs")),
            (
                2413,
                adds_field("crates/core/src/task.rs", "Task", "approved_text"),
            ),
        ];
        let b = blame_by_cause(&out, &diffs);
        assert_eq!(b.len(), 1);
        assert_eq!(b[0].0, 2413);
        assert!(b[0].1.contains("E0063"), "{}", b[0].1);
        assert!(b[0].1.contains("Default::default()"), "{}", b[0].1);
    }

    #[test]
    fn blame_by_cause_reaches_a_file_no_task_touched() {
        let out = e0063(
            "project",
            "mason_daemon::remote::BatchOwner",
            "crates/daemon/tests/it/batch_flex_lease.rs:16:5",
        );
        let diffs = vec![
            (1, edits("README.md")),
            (
                2536,
                adds_field("crates/daemon/src/remote.rs", "BatchOwner", "project"),
            ),
        ];
        let b = blame_by_cause(&out, &diffs);
        assert_eq!(b.iter().map(|x| x.0).collect::<Vec<_>>(), vec![2536]);
    }

    #[test]
    fn blame_by_cause_blames_two_errors_in_one_output_separately() {
        let out = format!(
            "{}{}",
            e0063("approved_text", "Task", "a.rs:1:1"),
            e0063("project", "BatchOwner", "b.rs:2:2")
        );
        let diffs = vec![
            (2413, adds_field("t.rs", "Task", "approved_text")),
            (2536, adds_field("r.rs", "BatchOwner", "project")),
        ];
        let mut ids: Vec<u64> = blame_by_cause(&out, &diffs).iter().map(|x| x.0).collect();
        ids.sort();
        assert_eq!(ids, vec![2413, 2536]);
    }

    #[test]
    fn blame_by_cause_prefers_the_named_type_over_the_same_field_name() {
        let out = e0063("project", "BatchOwner", "b.rs:2:2");
        let diffs = vec![
            (7, adds_field("x.rs", "Other", "project")),
            (8, adds_field("r.rs", "BatchOwner", "project")),
        ];
        let b = blame_by_cause(&out, &diffs);
        assert_eq!(b.iter().map(|x| x.0).collect::<Vec<_>>(), vec![8]);
    }

    #[test]
    fn blame_by_cause_is_empty_when_no_diff_matches() {
        let out = e0063("approved_text", "Task", "a.rs:1:1");
        let diffs = vec![(1, edits("a.rs"))];
        assert!(blame_by_cause(&out, &diffs).is_empty());
        assert!(blame_by_cause("warning: unused\n --> a.rs:1:1\n", &diffs).is_empty());
    }

    #[test]
    fn blame_by_cause_reads_missing_methods_and_unresolved_names() {
        let diff = "diff --git a/x.rs b/x.rs\n--- a/x.rs\n+++ b/x.rs\n@@ -1,2 +1,2 @@ impl Thing {\n-    pub fn old_name(&self) {}\n+    pub fn new_name(&self) {}\n";
        let out = "error[E0599]: no method named `old_name` found for struct `Thing` in the current scope\n --> a.rs:3:4\n";
        assert_eq!(blame_by_cause(out, &[(5, diff.to_string())])[0].0, 5);
        let diff2 = "diff --git a/m.rs b/m.rs\n--- a/m.rs\n+++ b/m.rs\n@@ -1,1 +1,0 @@\n-pub fn helper() {}\n";
        let out2 = "error[E0425]: cannot find function `helper` in this scope\n --> a.rs:3:4\n";
        assert_eq!(blame_by_cause(out2, &[(6, diff2.to_string())])[0].0, 6);
    }

    #[test]
    fn blame_by_cause_signature_is_equal_for_the_same_error_and_differs_otherwise() {
        let a = e0063("x", "T", "a.rs:1:1");
        assert_eq!(error_signature(&a), error_signature(&a));
        assert_ne!(
            error_signature(&a),
            error_signature(&e0063("x", "T", "a.rs:2:1"))
        );
        assert!(error_signature("all fine\n").is_empty());
    }
}

#[cfg(test)]
mod red_lane_plan_tests {
    use super::*;

    #[test]
    fn the_plan_leaves_non_fix_work_out_while_the_red_lane_is_on() {
        // A red fix waits or a batch of them runs: the lane is on.
        assert!(in_red_lane(true, false));
        assert!(in_red_lane(false, true));
        assert!(!in_red_lane(false, false));
        // Then every task but a red fix waits (the plan view and `form_and_start` agree).
        assert!(waits_for_red_fix(true, false));
        assert!(!waits_for_red_fix(true, true));
        assert!(!waits_for_red_fix(false, false));
        // A Rust-lane task is not let past a fix.
        let rust = Footprint::new(["crates/a/src/b.rs"], ["cargo-workspace"]);
        let fix = Footprint::new(["crates/a/src/lib.rs"], ["cargo-workspace"]);
        assert!(!passes_red_fixes(&rust, &[fix], &BTreeSet::new()));
    }

    #[test]
    fn a_client_only_task_passes_a_rust_red_fix_and_waits_for_one_it_touches() {
        let clients = |files: &[&str], suites: &[&str]| {
            let mut f = Footprint::new(files.iter().copied(), suites.iter().copied());
            f.lane = plan::Lane::Clients;
            f
        };
        let task = clients(&["clients/swift/App.swift"], &["swift-clients", "guards"]);
        let fix = Footprint::new(["crates/a/src/lib.rs"], ["cargo-workspace", "guards"]);
        let none = BTreeSet::new();
        // Sharing only `guards` does not hold it.
        assert!(passes_red_fixes(&task, std::slice::from_ref(&fix), &none));
        let waits = |fixes: &[Footprint], red: &BTreeSet<String>| {
            !passes_red_fixes(&task, fixes, red)
        };
        // A clients-lane fix, also beside a Rust one.
        let client_fix = clients(&["clients/compose/A.kt"], &["compose-clients"]);
        assert!(waits(&[fix.clone(), client_fix], &none));
        // A shared file.
        let shared_file = Footprint::new(["clients/swift/App.swift"], ["cargo-workspace"]);
        assert!(waits(&[shared_file], &none));
        // A shared client suite.
        let shared_suite = Footprint::new(["schemas/a.json"], ["cargo-workspace", "swift-clients"]);
        assert!(waits(&[shared_suite], &none));
        // A fix with no known footprint.
        assert!(waits(&[Footprint::default()], &none));
        // An own suite red at the base; another one's red does not hold it.
        assert!(waits(
            std::slice::from_ref(&fix),
            &["swift-clients".to_string()].into()
        ));
        assert!(!waits(
            std::slice::from_ref(&fix),
            &["cargo-workspace".to_string()].into()
        ));
    }

    #[test]
    fn a_batch_of_client_tasks_is_in_the_clients_lane_and_stacks_apart() {
        let mut client = Footprint::new(["clients/swift/App.swift"], ["swift-clients"]);
        client.lane = plan::Lane::Clients;
        let wait = |task: u64, footprint: Footprint| Wait {
            task: TaskId(task),
            run: StepRunId(task),
            branch: String::new(),
            head: String::new(),
            rank: task,
            ready_at: 0,
            footprint,
        };
        let members = [wait(1, client.clone()), wait(2, client.clone())];
        assert_eq!(batch_footprint(&members).lane, plan::Lane::Clients);
        let mixed = [wait(1, client.clone()), wait(2, Footprint::default())];
        assert_eq!(batch_footprint(&mixed).lane, plan::Lane::Rust);
        // A Rust group does not stack on a client batch it shares no file with.
        let p = ProjectId(1);
        let mut running = running_link(super::Tip::Verifying("m1".into()));
        running.footprint = client.clone();
        let l = landing_with(vec![running], &[]);
        l.seed_speculation(p, 2, &[]);
        let rust = Footprint::new(["crates/a/src/lib.rs"], ["cargo-workspace"]);
        assert!(l.stackable(p, 2, &rust).is_none());
        assert!(l.stackable(p, 2, &client).is_some());
    }

    fn running_link(tip: super::Tip) -> super::Running {
        let link = std::sync::Arc::new(super::Link::default());
        link.set_tip(tip);
        super::Running {
            slot: 0,
            footprint: Default::default(),
            link,
            red: false,
        }
    }

    fn landing_with(running: Vec<super::Running>, searching: &[usize]) -> super::Landing {
        let l = super::Landing::default();
        {
            let mut g = l.lock();
            g.running.insert(ProjectId(1), running);
            for i in searching {
                let p = std::sync::Arc::as_ptr(&g.running[&ProjectId(1)][*i].link) as usize;
                g.searching.insert(p);
            }
        }
        l
    }

    #[test]
    fn a_red_batch_in_repair_does_not_use_a_window_slot() {
        let p = ProjectId(1);
        // One batch in its red ladder and one verifying: a third stacks on the verifying one.
        let running = vec![
            running_link(super::Tip::Assembling),
            running_link(super::Tip::Verifying("m1".into())),
        ];
        let want = running[1].link.clone();
        let l = landing_with(running, &[0]);
        assert_eq!(l.seed_speculation(p, 2, &[]), 2);
        let got = l.stackable(p, 2, &Default::default()).expect("stacks beside the searched batch");
        assert!(std::sync::Arc::ptr_eq(&got, &want));
    }

    #[test]
    fn two_red_batches_in_repair_leave_room_to_stack_on_the_verifying_one() {
        let p = ProjectId(1);
        let running = vec![
            running_link(super::Tip::Assembling),
            running_link(super::Tip::Assembling),
            running_link(super::Tip::Verifying("m3".into())),
        ];
        let want = running[2].link.clone();
        let l = landing_with(running, &[0, 1]);
        l.seed_speculation(p, 2, &[]);
        let got = l.stackable(p, 2, &Default::default()).expect("window counts lane holders only");
        assert!(std::sync::Arc::ptr_eq(&got, &want));
    }

    #[test]
    fn a_full_window_of_lane_holders_still_refuses_to_stack() {
        let p = ProjectId(1);
        let running = vec![
            running_link(super::Tip::Verifying("m1".into())),
            running_link(super::Tip::Verifying("m2".into())),
        ];
        let l = landing_with(running, &[]);
        l.seed_speculation(p, 2, &[]);
        assert!(l.stackable(p, 2, &Default::default()).is_none());
    }

    #[test]
    fn the_wait_text_names_a_red_batch_as_searched_beside_the_queue() {
        let open = vec![(7, "fixing".to_string()), (9, "verifying".to_string())];
        assert_eq!(
            super::wait_text(&open, &[7]),
            "behind batch #9 (verifying)"
        );
        assert_eq!(
            super::wait_text(&open[..1], &[7]),
            "waiting for the batch window (red batch #7 is searched beside it)"
        );
        assert_eq!(super::wait_text(&[], &[]), "waiting for the batch window");
    }

    #[test]
    fn the_wait_text_skips_batches_that_left_the_line() {
        let open = vec![
            (2020, "red".to_string()),
            (2021, "repair round 2".to_string()),
            (2039, "verifying".to_string()),
        ];
        assert_eq!(super::blocking_batch(&open), Some((2039, "verifying".into())));
        assert_eq!(super::blocking_batch(&open[..2]), None);
    }
}
