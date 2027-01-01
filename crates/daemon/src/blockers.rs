// SPDX-License-Identifier: GPL-3.0-or-later

//! Releasing, adding and reviving a task's blockers (owner only). A blocker can
//! encode an ordering the owner wanted, so only the owner's identity may change
//! it. For a task imported from an issue, GitHub's relationship stays the source
//! of truth, with two owner overrides the tracker sync respects: a release (kept
//! until the relationship on GitHub changes) and an addition (kept always).

use crate::attention::{intervene, is_owner, Refusal};
use crate::daemon::{now_ms, Daemon};
use mason_core::*;
use mason_engine::World;
use mason_store::{state_name, StoreError};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

pub enum Which {
    All,
    From(Vec<TaskId>),
}

/// A blocker that will not land by itself: canceled or failed.
pub fn is_dead(s: State) -> bool {
    matches!(s, State::Canceled | State::Failed)
}

/// The blockers of a proposed or queued task that are canceled or failed.
pub fn dead_blockers(w: &World, t: &Task) -> Vec<(TaskId, State)> {
    if !matches!(t.state, State::Proposed | State::Queued) {
        return vec![];
    }
    t.blockers
        .iter()
        .filter_map(|b| w.tasks.get(b).map(|x| (*b, x.state, x.state_entered_at.0)))
        .filter(|(_, s, since)| {
            is_dead(*s)
                || (matches!(s, State::Deferred | State::NeedsAttention)
                    && w.now.0.saturating_sub(*since) > STUCK_BLOCKER_MS)
        })
        .map(|(b, s, _)| (b, s))
        .collect()
}

/// A blocker whose question the owner has answered is not waiting for the owner: its answer is
/// delivered when its own wait lands.
fn unanswered(
    dead: Vec<(TaskId, State)>,
    answered: &crate::deferred::Waits,
) -> Vec<(TaskId, State)> {
    dead.into_iter()
        .filter(|(b, s)| *s != State::NeedsAttention || !answered.contains_key(&b.0))
        .collect()
}

/// How long a blocker may sit deferred or waiting for the owner before it counts as one that
/// will not land by itself.
pub const STUCK_BLOCKER_MS: u64 = 24 * 60 * 60 * 1000;

/// The queued tasks that wait on `id`, directly or through other tasks that are themselves
/// waiting (`--after` or tracker blockers), ascending. A canceled, failed or finished task
/// does not count, nor does one reached only through it.
pub fn queued_dependents(w: &World, id: TaskId) -> Vec<TaskId> {
    let mut seen = BTreeSet::new();
    let mut out = BTreeSet::new();
    let mut todo = vec![id];
    while let Some(cur) = todo.pop() {
        for (tid, t) in w.tasks.iter() {
            if !t.blockers.contains(&cur) || !seen.insert(*tid) {
                continue;
            }
            if matches!(t.state, State::Queued) {
                out.insert(*tid);
                todo.push(*tid);
            } else if matches!(t.state, State::Proposed | State::Deferred) {
                todo.push(*tid);
            }
        }
    }
    out.into_iter().collect()
}

/// How many queued tasks wait on each task, counted as [`queued_dependents`] counts them, for
/// every queued task in one pass over the blockers (admission ranks every candidate, so one
/// [`queued_dependents`] walk each would be quadratic in the queue). Tasks no queued task waits
/// on are left out.
pub fn queued_dependent_counts(w: &World) -> HashMap<TaskId, usize> {
    let mut waiting_on: HashMap<TaskId, Vec<(TaskId, State)>> = HashMap::new();
    for (tid, t) in &w.tasks {
        for b in &t.blockers {
            waiting_on.entry(*b).or_default().push((*tid, t.state));
        }
    }
    let mut out = HashMap::new();
    for (id, t) in &w.tasks {
        if t.state != State::Queued {
            continue;
        }
        let mut seen = BTreeSet::new();
        let mut n = 0;
        let mut todo = vec![*id];
        while let Some(cur) = todo.pop() {
            for (tid, s) in waiting_on.get(&cur).map_or(&[][..], Vec::as_slice) {
                if !seen.insert(*tid) {
                    continue;
                }
                if *s == State::Queued {
                    n += 1;
                    todo.push(*tid);
                } else if matches!(s, State::Proposed | State::Deferred) {
                    todo.push(*tid);
                }
            }
        }
        if n > 0 {
            out.insert(*id, n);
        }
    }
    out
}

/// The order queued tasks are admitted in when a slot opens (under `max_in_flight` or for an LLM
/// session), as a tuple compared field by field:
///
/// ```text
/// (tracker priority, most queued dependents first, effective start, task id)
/// ```
///
/// Priority comes first (urgent is 0). Among equal priorities, the task more queued tasks wait
/// on (directly or through other waiting tasks, [`queued_dependents`]) goes first, whatever its
/// age; then the earliest start (first admission, or filing for a task never admitted), then
/// the lower id. Admission only: requests of tasks already running rank by
/// `mason_scheduler::Rank`, where `[order] unblock_credit_s` still applies.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AdmissionKey {
    priority: u8,
    dependents: std::cmp::Reverse<usize>,
    start: u64,
    id: u64,
}

impl AdmissionKey {
    pub fn new(t: &Task, dependents: usize) -> AdmissionKey {
        AdmissionKey {
            priority: t.priority as u8,
            dependents: std::cmp::Reverse(dependents),
            start: t.started_at.unwrap_or(t.enqueued_at).0,
            id: t.id.0,
        }
    }

    /// How many queued tasks wait on the task.
    pub fn dependents(&self) -> usize {
        self.dependents.0
    }
}

/// [`AdmissionKey`]s for the queued tasks of one world, with the dependent counts taken once.
pub struct QueueOrder(HashMap<TaskId, usize>);

impl QueueOrder {
    pub fn of(w: &World) -> QueueOrder {
        QueueOrder(queued_dependent_counts(w))
    }

    pub fn key(&self, t: &Task) -> AdmissionKey {
        AdmissionKey::new(t, self.0.get(&t.id).copied().unwrap_or(0))
    }
}

/// The wait line for a queued task that others wait on: it goes ahead of queued tasks of its
/// priority that fewer tasks wait on.
pub fn dependents_line(w: &World, id: TaskId) -> Option<String> {
    let deps = queued_dependents(w, id);
    if deps.is_empty() {
        return None;
    }
    let list = deps
        .iter()
        .map(|d| format!("#{}", d.0))
        .collect::<Vec<_>>()
        .join(", ");
    Some(format!(
        "starts ahead of same-priority tasks fewer wait on: {list} wait on it"
    ))
}

/// The start a task ranks by: when it started, less `credit_ms` if queued tasks wait on it
/// (`[order] unblock_credit_s`). Flat: the number of dependents does not matter.
pub fn ranked_start(w: &World, t: &Task, credit_ms: u64) -> u64 {
    let start = t.started_at.unwrap_or(t.enqueued_at).0;
    if credit_ms > 0 && !queued_dependents(w, t.id).is_empty() {
        start.saturating_sub(credit_ms)
    } else {
        start
    }
}

/// The wait line for a task that has the credit: "starts 30 min early: #A, #B wait on it".
pub fn credit_line(w: &World, id: TaskId, credit_ms: u64) -> Option<String> {
    let deps = queued_dependents(w, id);
    if credit_ms == 0 || deps.is_empty() {
        return None;
    }
    let list = deps
        .iter()
        .map(|d| format!("#{}", d.0))
        .collect::<Vec<_>>()
        .join(", ");
    Some(format!(
        "starts {} min early: {list} wait on it",
        credit_ms / 60_000
    ))
}

/// The commands that free a task from its dead blockers.
pub fn fix_commands(t: TaskId, dead: &[(TaskId, State)]) -> String {
    let mut v = vec![format!(
        "`mason task unblock {} --from {}`",
        t.0,
        dead.iter()
            .map(|(b, _)| b.0.to_string())
            .collect::<Vec<_>>()
            .join(",")
    )];
    for (b, s) in dead {
        v.push(match s {
            State::Canceled => format!("`mason task revive {}`", b.0),
            _ => format!("`mason task retry {}`", b.0),
        });
    }
    v.join(" or ")
}

fn names(dead: &[(TaskId, State)]) -> String {
    dead.iter()
        .map(|(b, s)| {
            format!(
                "#{} ({})",
                b.0,
                if *s == State::Canceled {
                    "cancelled"
                } else {
                    "failed"
                }
            )
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// "held: blocked by #8 (cancelled)" with the commands, for a task held by dead blockers.
pub fn held_line(w: &World, t: &Task, answered: &crate::deferred::Waits) -> Option<String> {
    let dead = unanswered(dead_blockers(w, t), answered);
    if dead.is_empty() {
        return None;
    }
    Some(format!(
        "held: blocked by {}; free it with {}",
        names(&dead),
        fix_commands(t.id, &dead)
    ))
}

/// The alert for a task held by a blocker that can no longer land.
pub fn alert_text(w: &World, t: &Task, answered: &crate::deferred::Waits) -> Option<String> {
    let dead = unanswered(dead_blockers(w, t), answered);
    if dead.is_empty() {
        return None;
    }
    Some(format!(
        "Task #{} is held: its blocker {} was canceled, failed, or has waited a day for the owner, and will not land by itself. Free it with {}",
        t.id.0,
        names(&dead),
        fix_commands(t.id, &dead)
    ))
}

/// One blocker as shown: its state, where it came from, and what can be done.
pub struct Link {
    pub task: TaskId,
    pub state: State,
    pub origin: &'static str,
    pub actions: Vec<&'static str>,
}

/// Where each of a task's blockers came from. A task imported from an issue has
/// the blockers GitHub lists "from GitHub"; every other one is "set by you".
pub fn links(d: &Daemon, w: &World, t: &Task) -> Vec<Link> {
    links_in(d, w, t, None)
}

/// A project's tracker rows and dependencies, read once for a build of many rows.
pub type TrackerRead = (
    Vec<mason_store::TrackerItemRow>,
    std::collections::BTreeMap<u64, BTreeSet<u64>>,
);

/// Gives a project's tracker reads by project id.
pub type TrackerFor<'a> = dyn Fn(&str) -> std::sync::Arc<TrackerRead> + 'a;

/// [`links`], with a project's tracker rows and deps taken from `tracker` (by project id) when
/// it gives them.
pub fn links_in(d: &Daemon, w: &World, t: &Task, tracker: Option<&TrackerFor<'_>>) -> Vec<Link> {
    if t.blockers.is_empty() {
        return vec![];
    }
    let from_github = github_blockers(d, t, tracker);
    let open = matches!(t.state, State::Proposed | State::Queued);
    t.blockers
        .iter()
        .map(|b| {
            let state = w.tasks.get(b).map_or(State::Canceled, |x| x.state);
            let mut actions = vec![];
            if open {
                actions.push("release");
            }
            match state {
                State::Canceled if w.tasks.get(b).is_some_and(|x| x.cancel_keeps_branch) => {
                    actions.push("revive")
                }
                State::Failed => actions.push("retry"),
                _ => {}
            }
            Link {
                task: *b,
                state,
                origin: if from_github.contains(b) {
                    "from GitHub"
                } else {
                    "set by you"
                },
                actions,
            }
        })
        .collect()
}

/// The blocker tasks GitHub's relationship put on this task.
fn github_blockers(d: &Daemon, t: &Task, tracker: Option<&TrackerFor<'_>>) -> BTreeSet<TaskId> {
    let Some(p) = d.project(t.project) else {
        return BTreeSet::new();
    };
    let read = match tracker {
        Some(f) => f(&p.id),
        None => {
            let rows = d.store.tracker_items(&p.id).unwrap_or_default();
            // The deps are only read for a task that has a row, as before.
            if !rows.iter().any(|r| r.task == t.id.0) {
                return BTreeSet::new();
            }
            std::sync::Arc::new((rows, d.store.tracker_deps(&p.id).unwrap_or_default()))
        }
    };
    let (rows, deps) = (&read.0, &read.1);
    let Some(row) = rows.iter().find(|r| r.task == t.id.0) else {
        return BTreeSet::new();
    };
    let nums = deps.get(&row.number).cloned().unwrap_or_default();
    rows.iter()
        .filter(|r| nums.contains(&r.number))
        .map(|r| TaskId(r.task))
        .collect()
}

fn owner_only(d: &Daemon, who: &str, what: &str) -> Result<(), Refusal> {
    if is_owner(d, who) {
        Ok(())
    } else {
        Err((
            403,
            format!("{who:?} is not the owner's identity; only the owner can {what}, because a blocker can encode an ordering the owner wanted"),
        ))
    }
}

fn refuse(e: StoreError, task: TaskId) -> Refusal {
    use mason_engine::ReduceError as R;
    match e {
        StoreError::Rejected(R::BlockerCycle(path)) => (
            422,
            format!(
                "that would be a cycle: {}",
                path.iter()
                    .map(|t| format!("#{}", t.0))
                    .collect::<Vec<_>>()
                    .join(" -> ")
            ),
        ),
        StoreError::Rejected(R::NotABlocker(b)) => {
            (409, format!("#{} is not a blocker of #{}", b.0, task.0))
        }
        StoreError::Rejected(R::UnknownTask(t)) => (404, format!("no task #{}", t.0)),
        StoreError::Rejected(R::Illegal { from, .. }) => (
            409,
            format!(
                "task #{} is {}; blockers can change only while it is queued (or proposed)",
                task.0,
                state_name(from)
            ),
        ),
        other => (500, other.to_string()),
    }
}

fn task_of(w: &World, id: TaskId) -> Result<&Task, Refusal> {
    w.tasks.get(&id).ok_or((404, format!("no task #{}", id.0)))
}

fn describe(w: &World, t: TaskId) -> String {
    match w.tasks.get(&t) {
        Some(x) if x.blockers.is_empty() => {
            format!("task #{} has no blockers left and can be claimed", t.0)
        }
        Some(x) => format!(
            "task #{} is still held by {}",
            t.0,
            x.blockers
                .iter()
                .map(|b| format!("#{}", b.0))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        None => String::new(),
    }
}

fn issue_of(d: &Daemon, t: &Task) -> Option<(String, u64)> {
    let p = d.project(t.project)?;
    d.store
        .tracker_items(&p.id)
        .ok()?
        .into_iter()
        .find(|r| r.task == t.id.0)
        .map(|r| (p.id.clone(), r.number))
}

/// Release a task from some or all of its blockers.
pub fn release(d: &Arc<Daemon>, who: &str, task: TaskId, which: Which) -> Result<String, Refusal> {
    owner_only(d, who, "release a blocker")?;
    let _quiet = d.tracker.quiet();
    let w = d.world().map_err(|e| (500, e.to_string()))?;
    let t = task_of(&w, task)?;
    if !matches!(t.state, State::Proposed | State::Queued) {
        return Err((
            409,
            format!(
                "task #{} is {}; blockers can change only while it is queued (or proposed)",
                task.0,
                state_name(t.state)
            ),
        ));
    }
    let released: Vec<TaskId> = match which {
        Which::All => t.blockers.iter().copied().collect(),
        Which::From(v) => v,
    };
    if released.is_empty() {
        return Err((409, format!("task #{} has no blockers to release", task.0)));
    }
    d.emit(EventKind::BlockersChanged {
        task,
        released: released.clone(),
        added: vec![],
    })
    .map_err(|e| refuse(e, task))?;
    // GitHub still lists what was released: remember that the owner released it.
    if let Some((project, number)) = issue_of(d, t) {
        let rows = d.store.tracker_items(&project).unwrap_or_default();
        let mut deps = d.store.tracker_deps(&project).unwrap_or_default();
        let mut mine = deps.remove(&number).unwrap_or_default();
        for r in &released {
            let _ = d
                .store
                .drop_tracker_overrides(&project, number, Some("add"), Some(r.0));
            if let Some(n) = rows.iter().find(|x| x.task == r.0).map(|x| x.number) {
                if mine.remove(&n) {
                    let _ =
                        d.store
                            .put_tracker_override(&project, number, r.0, "release", now_ms());
                }
            }
        }
        let v: Vec<u64> = mine.into_iter().collect();
        let _ = d.store.set_tracker_deps(&project, number, &v);
    }
    let ids = released
        .iter()
        .map(|b| format!("#{}", b.0))
        .collect::<Vec<_>>()
        .join(", ");
    intervene(d, "unblock", Some(task), who, &ids, "");
    let w = d.world().map_err(|e| (500, e.to_string()))?;
    Ok(format!(
        "released task #{} from {ids}; {}",
        task.0,
        describe(&w, task)
    ))
}

/// Add blockers to a task that has not started.
pub fn block(
    d: &Arc<Daemon>,
    who: &str,
    task: TaskId,
    after: &[TaskId],
) -> Result<String, Refusal> {
    owner_only(d, who, "add a blocker")?;
    let _quiet = d.tracker.quiet();
    let w = d.world().map_err(|e| (500, e.to_string()))?;
    let t = task_of(&w, task)?;
    if after.is_empty() {
        return Err((400, "name the tasks to wait for".into()));
    }
    crate::http::check_after(d, after).map_err(|e| (409, e))?;
    if after.contains(&task) {
        return Err((422, format!("that would be a cycle: #{0} -> #{0}", task.0)));
    }
    let fresh: Vec<TaskId> = after
        .iter()
        .copied()
        .filter(|b| !t.blockers.contains(b))
        .collect();
    if fresh.is_empty() {
        return Err((409, format!("task #{} is already blocked by those", task.0)));
    }
    d.emit(EventKind::BlockersChanged {
        task,
        released: vec![],
        added: fresh.clone(),
    })
    .map_err(|e| refuse(e, task))?;
    if let Some((project, number)) = issue_of(d, t) {
        for b in &fresh {
            let _ = d
                .store
                .put_tracker_override(&project, number, b.0, "add", now_ms());
        }
    }
    let ids = fresh
        .iter()
        .map(|b| format!("#{}", b.0))
        .collect::<Vec<_>>()
        .join(", ");
    intervene(d, "block", Some(task), who, &ids, "");
    let w = d.world().map_err(|e| (500, e.to_string()))?;
    Ok(format!(
        "task #{} now waits for {ids}; {}",
        task.0,
        describe(&w, task)
    ))
}

/// Put a canceled task whose branch was kept back in the queue.
pub fn revive(d: &Arc<Daemon>, who: &str, task: TaskId) -> Result<String, Refusal> {
    owner_only(d, who, "revive a task")?;
    let _quiet = d.tracker.quiet();
    let w = d.world().map_err(|e| (500, e.to_string()))?;
    let t = task_of(&w, task)?;
    if t.state != State::Canceled {
        return Err((
            409,
            format!(
                "task #{} is {}; only a canceled task can be revived (a failed one is retried with `mason task retry {}`)",
                task.0,
                state_name(t.state),
                task.0
            ),
        ));
    }
    if !t.cancel_keeps_branch {
        return Err((
            409,
            format!(
                "task #{} was canceled with its branch deleted; there is nothing to revive",
                task.0
            ),
        ));
    }
    if let Some((project, number)) = issue_of(d, t) {
        let open = d
            .store
            .tracker_items(&project)
            .unwrap_or_default()
            .iter()
            .any(|r| r.number == number && r.open);
        if !open {
            return Err((409, format!("issue #{number} is closed on the tracker; reopen it first, or the next poll would cancel the task again")));
        }
    }
    d.emit(EventKind::Revived { task })
        .map_err(|e| refuse(e, task))?;
    intervene(d, "revive", Some(task), who, "", "");
    Ok(format!(
        "task #{} is queued again, with its branch and links kept",
        task.0
    ))
}

/// For `mason task show`, the JSON of a task's blockers.
pub fn links_json(d: &Daemon, w: &World, t: &Task) -> serde_json::Value {
    serde_json::json!(links(d, w, t)
        .iter()
        .map(|l| serde_json::json!({
            "task": l.task.0,
            "state": state_name(l.state),
            "origin": l.origin,
            "actions": l.actions,
        }))
        .collect::<Vec<_>>())
}

/// The overrides for a project, keyed by issue: released tasks and added tasks.
pub fn overrides(
    d: &Daemon,
    project: &str,
) -> (
    BTreeMap<u64, BTreeSet<TaskId>>,
    BTreeMap<u64, BTreeSet<TaskId>>,
) {
    let mut rel: BTreeMap<u64, BTreeSet<TaskId>> = BTreeMap::new();
    let mut add: BTreeMap<u64, BTreeSet<TaskId>> = BTreeMap::new();
    for (n, b, kind) in d.store.tracker_overrides(project).unwrap_or_default() {
        let m = if kind == "release" {
            &mut rel
        } else {
            &mut add
        };
        m.entry(n).or_default().insert(TaskId(b));
    }
    (rel, add)
}

#[cfg(test)]
mod credit_tests {
    use super::*;

    const MIN: u64 = 60_000;
    const CREDIT: u64 = 30 * MIN;

    fn task(id: u64, state: State, started_min: u64, blockers: &[u64]) -> Task {
        Task {
            approved_text: None,
            id: TaskId(id),
            project: ProjectId(1),
            title: String::new(),
            body: String::new(),
            priority: Priority::Normal,
            trust: TrustSource::Owner,
            enqueued_at: Timestamp((100 + started_min) * MIN),
            state_entered_at: Timestamp(0),
            state,
            activity: Activity::Waiting(WaitReason::Slot),
            landed: None,
            explored: false,
            blockers: blockers.iter().map(|b| TaskId(*b)).collect(),
            needed: blockers.iter().map(|b| TaskId(*b)).collect(),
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

    /// Task 1 (the other) started at minute 0; task 2 (blocker) at `blocker_min`; 3 waits on 2.
    fn world(blocker_min: u64, dependent: State) -> World {
        let mut w = World::new();
        for t in [
            task(1, State::Testing, 0, &[]),
            task(2, State::Testing, blocker_min, &[]),
            task(3, dependent, 5, &[2]),
        ] {
            w.tasks.insert(t.id, t);
        }
        w
    }

    fn first(w: &World, credit: u64) -> u64 {
        let rank = |id: u64| {
            let t = &w.tasks[&TaskId(id)];
            mason_scheduler::Rank::new(false, 1, 2, ranked_start(w, t, credit), id, false)
        };
        if rank(2) < rank(1) {
            2
        } else {
            1
        }
    }

    fn with(mut t: Task, priority: Priority) -> Task {
        t.priority = priority;
        t
    }

    /// The queued candidates (ids below 10) in admission order.
    fn admission_order(w: &World) -> Vec<u64> {
        let order = QueueOrder::of(w);
        let mut ids: Vec<&Task> = w.tasks.values().filter(|t| t.id.0 < 10).collect();
        ids.sort_by_key(|t| order.key(t));
        ids.iter().map(|t| t.id.0).collect()
    }

    fn world_of(tasks: Vec<Task>) -> World {
        let mut w = World::new();
        for t in tasks {
            w.tasks.insert(t.id, t);
        }
        w
    }

    #[test]
    fn a_blocker_whose_question_was_answered_is_not_waiting_for_the_owner() {
        let dead = vec![
            (TaskId(1), State::NeedsAttention),
            (TaskId(2), State::NeedsAttention),
            (TaskId(3), State::Failed),
        ];
        let answered = [1, 3]
            .into_iter()
            .map(|id| {
                (
                    id,
                    crate::deferred::Wait {
                        option: 0,
                        tasks: vec![9],
                        at_ms: 0,
                    },
                )
            })
            .collect();
        // A failed blocker stays dead whatever was answered.
        assert_eq!(
            unanswered(dead, &answered),
            vec![
                (TaskId(2), State::NeedsAttention),
                (TaskId(3), State::Failed)
            ]
        );
    }

    #[test]
    fn admission_puts_priority_before_dependents() {
        // 1: normal, oldest, two queued tasks wait on it; 2: high, youngest, none do.
        let w = world_of(vec![
            task(1, State::Queued, 0, &[]),
            with(task(2, State::Queued, 50, &[]), Priority::High),
            task(11, State::Queued, 1, &[1]),
            task(12, State::Queued, 1, &[1]),
        ]);
        assert_eq!(admission_order(&w), [2, 1]);
    }

    #[test]
    fn admission_puts_more_dependents_before_age() {
        // 1: oldest, none wait on it; 2: one waits on it; 3: youngest, two wait on it (one of
        // them through a proposed task). The credit's 30 minutes play no part.
        let w = world_of(vec![
            task(1, State::Queued, 0, &[]),
            task(2, State::Queued, 120, &[]),
            task(3, State::Queued, 240, &[]),
            task(11, State::Queued, 1, &[2]),
            task(12, State::Queued, 1, &[3]),
            task(13, State::Proposed, 1, &[3]),
            task(14, State::Queued, 1, &[13]),
        ]);
        assert_eq!(admission_order(&w), [3, 2, 1]);
    }

    #[test]
    fn admission_breaks_a_tie_of_priority_and_dependents_by_age_then_id() {
        let w = world_of(vec![
            task(1, State::Queued, 30, &[]),
            task(2, State::Queued, 10, &[]),
            task(3, State::Queued, 30, &[]),
            task(11, State::Queued, 1, &[1]),
            task(12, State::Queued, 1, &[2]),
            task(13, State::Queued, 1, &[3]),
        ]);
        assert_eq!(admission_order(&w), [2, 1, 3]);
    }

    #[test]
    fn the_counts_taken_at_once_match_queued_dependents() {
        // A chain through proposed and deferred tasks, a canceled branch, a cycle, and a
        // dependent reached twice.
        let w = world_of(vec![
            task(1, State::Queued, 0, &[]),
            task(2, State::Queued, 0, &[1]),
            task(3, State::Proposed, 0, &[1]),
            task(4, State::Queued, 0, &[3, 2]),
            task(5, State::Deferred, 0, &[4]),
            task(6, State::Queued, 0, &[5]),
            task(7, State::Canceled, 0, &[1]),
            task(8, State::Queued, 0, &[7]),
            task(9, State::Queued, 0, &[9, 6]),
            task(10, State::Testing, 0, &[]),
            task(11, State::Queued, 0, &[10]),
        ]);
        let counts = queued_dependent_counts(&w);
        for id in w.tasks.keys() {
            let want = if w.tasks[id].state == State::Queued {
                queued_dependents(&w, *id).len()
            } else {
                0
            };
            assert_eq!(counts.get(id).copied().unwrap_or(0), want, "task {}", id.0);
        }
        assert_eq!(counts.get(&TaskId(1)), Some(&4));
    }

    #[test]
    fn a_queued_task_others_wait_on_says_why_it_goes_ahead() {
        let w = world_of(vec![
            task(1, State::Queued, 0, &[]),
            task(2, State::Queued, 0, &[1]),
        ]);
        assert_eq!(
            dependents_line(&w, TaskId(1)).as_deref(),
            Some("starts ahead of same-priority tasks fewer wait on: #2 wait on it")
        );
        assert_eq!(dependents_line(&w, TaskId(2)), None);
    }

    #[test]
    fn a_blocker_within_the_credit_goes_first() {
        assert_eq!(first(&world(20, State::Queued), CREDIT), 2);
    }

    #[test]
    fn a_blocker_beyond_the_credit_does_not() {
        assert_eq!(first(&world(40, State::Queued), CREDIT), 1);
    }

    #[test]
    fn credit_zero_changes_nothing() {
        assert_eq!(first(&world(20, State::Queued), 0), 1);
    }

    #[test]
    fn a_canceled_dependent_loses_the_credit() {
        assert_eq!(first(&world(20, State::Canceled), CREDIT), 1);
    }

    #[test]
    fn dependents_count_through_other_tasks_and_the_line_names_them() {
        let mut w = world(20, State::Queued);
        let t4 = task(4, State::Queued, 6, &[3]);
        w.tasks.insert(t4.id, t4);
        assert_eq!(queued_dependents(&w, TaskId(2)), vec![TaskId(3), TaskId(4)]);
        assert_eq!(
            credit_line(&w, TaskId(2), CREDIT).unwrap(),
            "starts 30 min early: #3, #4 wait on it"
        );
        assert_eq!(credit_line(&w, TaskId(1), CREDIT), None);
    }
}
