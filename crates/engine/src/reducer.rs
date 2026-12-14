// SPDX-License-Identifier: GPL-3.0-or-later

use crate::World;
use mason_core::*;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReduceError {
    UnknownTask(TaskId),
    UnknownProject(ProjectId),
    DuplicateProject(ProjectId),
    /// A rename to a name another project already uses.
    NameTaken(String),
    /// The event is not allowed from the task's current state.
    Illegal {
        from: State,
        event: &'static str,
    },
    /// Admission refused: the task is held, paused or waiting on its start time.
    NotClaimable(Activity),
    /// The answer names a decision that is not the task's open one.
    StaleAnswer,
    BadRetryTarget(State),
    /// Adding the blocker would close a loop; the path starts and ends at the task.
    BlockerCycle(Vec<TaskId>),
    NoSuchWait,
    /// A release names a task that is not one of the task's blockers.
    NotABlocker(TaskId),
    /// A release event names a build that was never created.
    UnknownRelease {
        project: ProjectId,
        train: String,
        build: u64,
    },
    /// A new build's number is not above every earlier one of its train.
    BuildNumberTaken {
        train: String,
        build: u64,
        highest: u64,
    },
    /// The build already has an outcome; no more steps, runs or artifacts.
    ReleaseFinished(&'static str),
    /// A plan event names a plan that was never created.
    UnknownPlan(PlanId),
    /// The plan event is not allowed from the plan's phase, or breaks a plan rule.
    PlanRefused(&'static str),
    /// An owner-action task needs at least one checklist item.
    EmptyChecklist,
    /// The checklist has no item of that name.
    UnknownChecklistItem(String),
    /// A step started twice, or ended without having started, or ended twice.
    StepOrder {
        step: String,
        event: &'static str,
    },
}

/// Create a queued or proposed task and its id (shared by `TaskFiled` and `OwnerActionFiled`).
#[allow(clippy::too_many_arguments)]
fn file_task(
    w: &mut World,
    fx: &mut Vec<Effect>,
    project: ProjectId,
    title: &str,
    body: &str,
    priority: Priority,
    trust: TrustSource,
    explored: bool,
    proposed: bool,
    blockers: &[TaskId],
    not_before: Option<Timestamp>,
) -> Result<TaskId, ReduceError> {
    if !w.projects.contains_key(&project) {
        return Err(ReduceError::UnknownProject(project));
    }
    for b in blockers {
        get(w, *b)?;
    }
    let id = TaskId(w.next_task);
    w.next_task += 1;
    let task = Task {
        id,
        project,
        title: title.to_string(),
        body: body.to_string(),
        priority,
        trust,
        enqueued_at: w.now,
        state_entered_at: w.now,
        state: if proposed {
            State::Proposed
        } else {
            State::Queued
        },
        activity: Activity::Idle, // recomputed by refresh
        landed: None,
        explored,
        blockers: blockers.iter().copied().collect(),
        needed: blockers.iter().copied().collect(),
        not_before,
        paused: false,
        failures: 0,
        attempts: BTreeMap::new(),
        decision: None,
        cancel_keeps_branch: true,
        failure: None,
        failure_class: None,
        failure_cause: None,
        def: String::new(),
        step: String::new(),
        step_attempts: BTreeMap::new(),
        route: None,
        explore_returns: 0,
        approved: false,
        approved_text: None,
        force_explore: false,
        refine: None,
        split_into: vec![],
        started_at: None,
        // A split files tasks outside the single writer below, so the first mark is made here.
        state_log: vec![StateMark {
            state: if proposed {
                State::Proposed
            } else {
                State::Queued
            },
            at: w.now,
        }],
    };
    w.tasks.insert(id, task);
    fx.push(Effect::TaskCreated { task: id });
    Ok(id)
}

fn name(k: &EventKind) -> &'static str {
    use EventKind::*;
    match k {
        ProjectRegistered { .. } => "ProjectRegistered",
        ProjectRenamed { .. } => "ProjectRenamed",
        TaskFiled { .. } => "TaskFiled",
        OwnerActionFiled { .. } => "OwnerActionFiled",
        OwnerActionTicked { .. } => "OwnerActionTicked",
        OwnerActionUnticked { .. } => "OwnerActionUnticked",
        OwnerActionItemRevised { .. } => "OwnerActionItemRevised",
        Approved { .. } => "Approved",
        ApprovedRefined { .. } => "ApprovedRefined",
        RefineMarked { .. } => "RefineMarked",
        TaskSplit { .. } => "TaskSplit",
        Rejected { .. } => "Rejected",
        Deferred { .. } => "Deferred",
        Undeferred { .. } => "Undeferred",
        Admitted { .. } => "Admitted",
        StepSucceeded { .. } => "StepSucceeded",
        SentBack { .. } => "SentBack",
        ExplorationRequested { .. } => "ExplorationRequested",
        QuestionAsked { .. } => "QuestionAsked",
        Answered { .. } => "Answered",
        ReviewCapped { .. } => "ReviewCapped",
        ReviewCapAccepted { .. } => "ReviewCapAccepted",
        StepFailed { .. } => "StepFailed",
        Retried { .. } => "Retried",
        Repinned { .. } => "Repinned",
        HeldBehind { .. } => "HeldBehind",
        ExploreAnyway { .. } => "ExploreAnyway",
        Canceled { .. } => "Canceled",
        ClosedNoChange { .. } => "ClosedNoChange",
        Paused { .. } => "Paused",
        Resumed { .. } => "Resumed",
        WaitStarted { .. } => "WaitStarted",
        WaitEnded { .. } => "WaitEnded",
        BlockerAdded { .. } => "BlockerAdded",
        BlockerRemoved { .. } => "BlockerRemoved",
        BlockersChanged { .. } => "BlockersChanged",
        Revived { .. } => "Revived",
        Reopened { .. } => "Reopened",
        TrackerEdited { .. } => "TrackerEdited",
        TestingPauseStarted { .. } => "TestingPauseStarted",
        TestingPauseEnded { .. } => "TestingPauseEnded",
        ReleaseBuildCreated { .. } => "ReleaseBuildCreated",
        ReleaseCiOverrideRecorded { .. } => "ReleaseCiOverrideRecorded",
        ReleaseStepStarted { .. } => "ReleaseStepStarted",
        ReleaseStepDone { .. } => "ReleaseStepDone",
        ReleaseStepFailed { .. } => "ReleaseStepFailed",
        ReleaseStepSkipped { .. } => "ReleaseStepSkipped",
        ReleaseProviderRunAttached { .. } => "ReleaseProviderRunAttached",
        ReleaseArtifactRecorded { .. } => "ReleaseArtifactRecorded",
        ReleaseAssetRecorded { .. } => "ReleaseAssetRecorded",
        ReleaseNotesDrafted { .. } => "ReleaseNotesDrafted",
        ReleaseNotesEdited { .. } => "ReleaseNotesEdited",
        ReleaseNotesRecorded { .. } => "ReleaseNotesRecorded",
        ReleaseNotesStale { .. } => "ReleaseNotesStale",
        ReleaseOutcomeRecorded { .. } => "ReleaseOutcomeRecorded",
        ReleaseCancelled { .. } => "ReleaseCancelled",
        ReleaseVisibilityChanged { .. } => "ReleaseVisibilityChanged",
        IntakeDecided { .. } => "IntakeDecided",
        ReleasePlanCreated { .. } => "ReleasePlanCreated",
        ReleasePlanMembersChanged { .. } => "ReleasePlanMembersChanged",
        ReleasePlanCardRaised { .. } => "ReleasePlanCardRaised",
        ReleasePlanCardAnswered { .. } => "ReleasePlanCardAnswered",
        ReleasePlanStarting { .. } => "ReleasePlanStarting",
        ReleasePlanBuildStarted { .. } => "ReleasePlanBuildStarted",
        ReleasePlanCancelled { .. } => "ReleasePlanCancelled",
        Tick => "Tick",
    }
}

/// What one event changed, so a store can write just those rows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Touched {
    pub projects: Vec<ProjectId>,
    pub tasks: Vec<TaskId>,
    pub decisions: Vec<DecisionId>,
    pub releases: Vec<ReleaseId>,
}

/// The pure transition function. On error the input world is untouched.
pub fn reduce(world: &World, event: &Event) -> Result<(World, Vec<Effect>), ReduceError> {
    let mut w = world.clone();
    let (fx, _) = reduce_in_place(&mut w, event)?;
    Ok((w, fx))
}

/// The same transition applied to `w` itself, with no copy. On error `w` is
/// exactly as it was: every refusal happens before any change.
pub fn reduce_in_place(
    w: &mut World,
    event: &Event,
) -> Result<(Vec<Effect>, Touched), ReduceError> {
    let mut fx = Vec::new();
    let old_now = w.now;
    if event.at > w.now {
        w.now = event.at;
    }
    let mut touched = Touched::default();
    let subject = match &event.kind {
        EventKind::TaskFiled { .. } | EventKind::OwnerActionFiled { .. } => {
            Some(TaskId(w.next_task))
        }
        k => task_of(k),
    };
    match &event.kind {
        EventKind::ProjectRegistered { project, .. }
        | EventKind::ProjectRenamed { project, .. } => touched.projects.push(*project),
        EventKind::QuestionAsked { .. } | EventKind::ReviewCapped { .. } => {
            touched.decisions.push(DecisionId(w.next_decision))
        }
        EventKind::Answered { decision, .. } | EventKind::ReviewCapAccepted { decision, .. } => {
            touched.decisions.push(*decision)
        }
        k => {
            if let Some((project, train, build)) = release_key(k) {
                if matches!(k, EventKind::ReleaseBuildCreated { .. }) {
                    touched.releases.push(w.next_release_id());
                } else if let Some(r) = w.release_of(project, train, build) {
                    touched.releases.push(r.id);
                }
            }
        }
    }
    let state_before = subject.and_then(|id| w.tasks.get(&id).map(|t| t.state));
    if let Err(e) = apply(w, &event.kind, &mut fx) {
        w.now = old_now;
        return Err(e);
    }
    // The only writer of `state_entered_at`: a task whose state differs from
    // before (or is new) entered its present state now. Only the event's own
    // task can change state.
    let now = w.now;
    if let Some(id) = subject {
        if let Some(t) = w.tasks.get_mut(&id) {
            if state_before != Some(t.state) {
                t.state_entered_at = now;
                if t.state_log.last().map(|m| m.state) != Some(t.state) {
                    t.state_log.push(StateMark {
                        state: t.state,
                        at: now,
                    });
                }
            }
            touched.tasks.push(id);
        }
    }
    // A split files several tasks besides its own: they are touched too.
    if matches!(event.kind, EventKind::TaskSplit { .. }) {
        for e in &fx {
            if let Effect::TaskCreated { task } = e {
                touched.tasks.push(*task);
            }
        }
    }
    for task in w.refresh(&mut touched.tasks) {
        fx.push(Effect::WakeScheduler { task });
    }
    touched.tasks.sort();
    touched.tasks.dedup();
    Ok((fx, touched))
}

/// The task an event is about, if it names one.
fn task_of(k: &EventKind) -> Option<TaskId> {
    use EventKind::*;
    match k {
        ProjectRegistered { .. }
        | ProjectRenamed { .. }
        | TestingPauseStarted { .. }
        | TestingPauseEnded { .. }
        | TaskFiled { .. }
        | OwnerActionFiled { .. }
        | IntakeDecided { .. }
        | Tick => None,
        ReleaseBuildCreated { .. }
        | ReleaseCiOverrideRecorded { .. }
        | ReleaseStepStarted { .. }
        | ReleaseStepDone { .. }
        | ReleaseStepFailed { .. }
        | ReleaseStepSkipped { .. }
        | ReleaseProviderRunAttached { .. }
        | ReleaseArtifactRecorded { .. }
        | ReleaseAssetRecorded { .. }
        | ReleaseNotesDrafted { .. }
        | ReleaseNotesEdited { .. }
        | ReleaseNotesRecorded { .. }
        | ReleaseNotesStale { .. }
        | ReleaseOutcomeRecorded { .. }
        | ReleaseCancelled { .. }
        | ReleaseVisibilityChanged { .. }
        | ReleasePlanCreated { .. }
        | ReleasePlanMembersChanged { .. }
        | ReleasePlanCardRaised { .. }
        | ReleasePlanCardAnswered { .. }
        | ReleasePlanStarting { .. }
        | ReleasePlanBuildStarted { .. }
        | ReleasePlanCancelled { .. } => None,
        OwnerActionTicked { task, .. }
        | OwnerActionUnticked { task, .. }
        | OwnerActionItemRevised { task, .. }
        | Approved { task }
        | TaskSplit { parent: task, .. }
        | Rejected { task }
        | Deferred { task }
        | Undeferred { task }
        | Admitted { task, .. }
        | StepSucceeded { task, .. }
        | SentBack { task, .. }
        | ExplorationRequested { task, .. }
        | QuestionAsked { task, .. }
        | Answered { task, .. }
        | ReviewCapped { task, .. }
        | ReviewCapAccepted { task, .. }
        | StepFailed { task, .. }
        | Retried { task, .. }
        | Repinned { task, .. }
        | HeldBehind { task, .. }
        | ExploreAnyway { task, .. }
        | ApprovedRefined { task }
        | RefineMarked { task, .. }
        | Canceled { task, .. }
        | ClosedNoChange { task, .. }
        | Paused { task }
        | Resumed { task }
        | WaitStarted { task, .. }
        | WaitEnded { task }
        | BlockerAdded { task, .. }
        | BlockerRemoved { task, .. }
        | BlockersChanged { task, .. }
        | Revived { task }
        | Reopened { task, .. }
        | TrackerEdited { task, .. } => Some(*task),
    }
}

/// The build a release event names: (project, train, build).
fn release_key(k: &EventKind) -> Option<(ProjectId, &str, u64)> {
    use EventKind::*;
    match k {
        ReleaseBuildCreated {
            project,
            train,
            build,
            ..
        }
        | ReleaseCiOverrideRecorded {
            project,
            train,
            build,
            ..
        }
        | ReleaseStepStarted {
            project,
            train,
            build,
            ..
        }
        | ReleaseStepDone {
            project,
            train,
            build,
            ..
        }
        | ReleaseStepFailed {
            project,
            train,
            build,
            ..
        }
        | ReleaseStepSkipped {
            project,
            train,
            build,
            ..
        }
        | ReleaseProviderRunAttached {
            project,
            train,
            build,
            ..
        }
        | ReleaseAssetRecorded {
            project,
            train,
            build,
            ..
        }
        | ReleaseArtifactRecorded {
            project,
            train,
            build,
            ..
        }
        | ReleaseNotesDrafted {
            project,
            train,
            build,
            ..
        }
        | ReleaseNotesEdited {
            project,
            train,
            build,
            ..
        }
        | ReleaseNotesRecorded {
            project,
            train,
            build,
            ..
        }
        | ReleaseNotesStale {
            project,
            train,
            build,
            ..
        }
        | ReleaseOutcomeRecorded {
            project,
            train,
            build,
            ..
        }
        | ReleaseCancelled {
            project,
            train,
            build,
            ..
        }
        | ReleaseVisibilityChanged {
            project,
            train,
            build,
            ..
        } => Some((*project, train.as_str(), *build)),
        _ => None,
    }
}

/// How far along the graph a category is. A step may be followed by one in the
/// same category or a later one; going back is only by sending work back.
fn order(s: State) -> u8 {
    match s {
        State::Exploring => 0,
        State::Developing => 1,
        // Testing and review may come in either order.
        State::Testing | State::Review => 2,
        State::Landing => 3,
        _ => 99,
    }
}

fn get(w: &World, id: TaskId) -> Result<&Task, ReduceError> {
    w.tasks.get(&id).ok_or(ReduceError::UnknownTask(id))
}

/// The record a release event names, or `UnknownRelease`.
/// The plan, which must be open (not starting, not over).
fn open_plan(w: &World, id: PlanId) -> Result<PlanId, ReduceError> {
    match w.plans.get(&id) {
        None => Err(ReduceError::UnknownPlan(id)),
        Some(p) if p.phase != PlanPhase::Open => {
            Err(ReduceError::PlanRefused("the plan is starting or over"))
        }
        Some(_) => Ok(id),
    }
}

fn release_id(w: &World, k: &EventKind) -> Result<ReleaseId, ReduceError> {
    let (project, train, build) = release_key(k).expect("a release event");
    w.release_of(project, train, build)
        .map(|r| r.id)
        .ok_or_else(|| ReduceError::UnknownRelease {
            project,
            train: train.to_string(),
            build,
        })
}

fn illegal(from: State, k: &EventKind) -> ReduceError {
    ReduceError::Illegal {
        from,
        event: name(k),
    }
}

/// The path `task -> blocker -> ... -> task` that adding the edge would close, if any.
fn would_cycle(w: &World, task: TaskId, blocker: TaskId) -> Option<Vec<TaskId>> {
    let mut seen = BTreeSet::new();
    // Each stack entry is the path from `blocker` to the node under test.
    let mut stack = vec![vec![blocker]];
    while let Some(path) = stack.pop() {
        let n = *path.last().expect("never empty");
        if n == task {
            let mut full = vec![task];
            full.extend(path);
            return Some(full);
        }
        if seen.insert(n) {
            if let Some(t) = w.tasks.get(&n) {
                for b in &t.blockers {
                    let mut p = path.clone();
                    p.push(*b);
                    stack.push(p);
                }
            }
        }
    }
    None
}

/// Stop whatever is running and release what it held.
fn wind_down(w: &mut World, task: TaskId, outcome: StepOutcome, fx: &mut Vec<Effect>) {
    if w.leave(task, outcome) {
        fx.push(Effect::StopStepHost { task });
    }
    fx.push(Effect::ReleaseLeases { task });
    w.settle(task);
}

fn apply(w: &mut World, k: &EventKind, fx: &mut Vec<Effect>) -> Result<(), ReduceError> {
    use EventKind as E;
    use State as S;
    match k {
        E::ProjectRegistered { project, name } => {
            if w.projects.contains_key(project) {
                return Err(ReduceError::DuplicateProject(*project));
            }
            w.projects.insert(
                *project,
                Project {
                    id: *project,
                    name: name.clone(),
                },
            );
        }
        E::ProjectRenamed { project, name } => {
            if !w.projects.contains_key(project) {
                return Err(ReduceError::UnknownProject(*project));
            }
            if w.projects
                .values()
                .any(|p| p.id != *project && p.name == *name)
            {
                return Err(ReduceError::NameTaken(name.clone()));
            }
            if let Some(p) = w.projects.get_mut(project) {
                p.name = name.clone();
            }
        }
        E::TestingPauseStarted { project, .. } | E::TestingPauseEnded { project, .. } => {
            if !w.projects.contains_key(project) {
                return Err(ReduceError::UnknownProject(*project));
            }
        }
        E::TaskFiled {
            project,
            title,
            body,
            priority,
            trust,
            explored,
            proposed,
            blockers,
            not_before,
        } => {
            file_task(
                w,
                fx,
                *project,
                title,
                body,
                *priority,
                *trust,
                *explored,
                *proposed,
                blockers,
                *not_before,
            )?;
        }
        E::OwnerActionFiled {
            project,
            title,
            checklist,
            blockers,
            body,
        } => {
            if checklist.is_empty() {
                return Err(ReduceError::EmptyChecklist);
            }
            // The body names the task's own id (its tick commands); it is the next id.
            let body = mason_core::owner_action::fill_task_id(body, w.next_task);
            let id = file_task(
                w,
                fx,
                *project,
                title,
                &body,
                Priority::Normal,
                TrustSource::Owner,
                true,
                false,
                blockers,
                None,
            )?;
            w.owner_actions.insert(id, checklist.clone());
        }
        E::OwnerActionTicked { task, item } => {
            get(w, *task)?;
            let known = w
                .owner_actions
                .get(task)
                .is_some_and(|c| c.iter().any(|i| i.name == *item));
            if !known {
                return Err(ReduceError::UnknownChecklistItem(item.clone()));
            }
            w.owner_ticks.entry(*task).or_default().insert(item.clone());
        }
        E::OwnerActionUnticked { task, item } => {
            get(w, *task)?;
            let known = w
                .owner_actions
                .get(task)
                .is_some_and(|c| c.iter().any(|i| i.name == *item));
            if !known {
                return Err(ReduceError::UnknownChecklistItem(item.clone()));
            }
            let removed = w.owner_ticks.get_mut(task).is_some_and(|t| t.remove(item));
            if !removed {
                return Err(ReduceError::UnknownChecklistItem(item.clone()));
            }
        }
        E::OwnerActionItemRevised {
            task,
            item,
            how,
            encode,
            verify,
            blocks,
        } => {
            get(w, *task)?;
            let items = w
                .owner_actions
                .get_mut(task)
                .filter(|c| c.iter().any(|i| i.name == *item))
                .ok_or_else(|| ReduceError::UnknownChecklistItem(item.clone()))?;
            for i in items.iter_mut().filter(|i| i.name == *item) {
                if let Some(h) = how {
                    i.how = h.clone();
                }
                if let Some(e) = encode {
                    i.encode = e.clone();
                }
                if let Some(v) = verify {
                    i.verify = v.clone();
                }
                if let Some(b) = blocks {
                    i.blocks = b.clone();
                }
            }
        }
        E::Approved { task } => {
            let from = get(w, *task)?.state;
            if !matches!(from, S::Proposed | S::Deferred) {
                return Err(illegal(from, k));
            }
            let t = w.tasks.get_mut(task).expect("exists");
            t.state = S::Queued;
            t.approved = true;
            t.approved_text = Some((t.title.clone(), t.body.clone()));
        }
        E::ApprovedRefined { task } => {
            let from = get(w, *task)?.state;
            if !matches!(from, S::Proposed | S::Deferred) {
                return Err(illegal(from, k));
            }
            let t = w.tasks.get_mut(task).expect("exists");
            t.state = S::Queued;
            t.approved = true;
            t.approved_text = Some((t.title.clone(), t.body.clone()));
            t.explored = true;
            t.refine = None;
        }
        E::TaskSplit { parent, parts } => {
            let from = get(w, *parent)?.state;
            if !matches!(from, S::Proposed | S::Deferred) || parts.is_empty() {
                return Err(illegal(from, k));
            }
            let (project, trust) = {
                let t = get(w, *parent)?;
                (t.project, t.trust)
            };
            if parts
                .iter()
                .enumerate()
                .any(|(i, p)| p.after.iter().any(|a| *a >= i))
            {
                return Err(illegal(from, k));
            }
            let mut made: Vec<TaskId> = vec![];
            for p in parts {
                let blockers: Vec<TaskId> = p.after.iter().map(|a| made[*a]).collect();
                let id = file_task(
                    w, fx, project, &p.title, &p.body, p.priority, trust, true, false, &blockers,
                    None,
                )?;
                let kid = w.tasks.get_mut(&id).expect("exists");
                kid.approved = true;
                kid.approved_text = Some((kid.title.clone(), kid.body.clone()));
                made.push(id);
            }
            let t = w.tasks.get_mut(parent).expect("exists");
            t.state = S::Canceled;
            t.refine = None;
            t.split_into = made;
        }
        E::RefineMarked { task, mark } => {
            let from = get(w, *task)?.state;
            if !matches!(from, S::Proposed | S::Deferred) {
                return Err(illegal(from, k));
            }
            w.tasks.get_mut(task).expect("exists").refine = RefineMark::from_name(mark);
        }
        E::Rejected { task } => {
            let from = get(w, *task)?.state;
            if !matches!(from, S::Proposed | S::Deferred) {
                return Err(illegal(from, k));
            }
            w.tasks.get_mut(task).expect("exists").state = S::Canceled;
        }
        E::Deferred { task } => {
            let from = get(w, *task)?.state;
            if from != S::Proposed {
                return Err(illegal(from, k));
            }
            w.tasks.get_mut(task).expect("exists").state = S::Deferred;
        }
        E::Undeferred { task } => {
            let from = get(w, *task)?.state;
            if from != S::Deferred {
                return Err(illegal(from, k));
            }
            w.tasks.get_mut(task).expect("exists").state = S::Proposed;
        }
        E::Admitted { task, entry } => {
            let t = get(w, *task)?;
            if t.state != S::Queued {
                return Err(illegal(t.state, k));
            }
            if t.activity != Activity::Waiting(WaitReason::Slot) {
                return Err(ReduceError::NotClaimable(t.activity.clone()));
            }
            let (to, name, route, def) = match entry {
                Some(e) => {
                    // The entry must be a step, and skipping exploring must not start in it.
                    if !e.state.is_step()
                        || (e.route.skipped_exploring() && e.state == S::Exploring)
                    {
                        return Err(illegal(t.state, k));
                    }
                    (e.state, e.step.clone(), e.route, e.def.clone())
                }
                None if t.explored_counts() => {
                    (S::Developing, String::new(), Route::Flag, String::new())
                }
                None => (S::Exploring, String::new(), Route::Explore, String::new()),
            };
            let tm = w.tasks.get_mut(task).expect("exists");
            tm.route = Some(route);
            tm.def = def;
            if tm.started_at.is_none() {
                tm.started_at = Some(w.now);
            }
            w.enter(*task, to, &name, fx);
        }
        E::StepSucceeded { task, next } => {
            let from = get(w, *task)?.state;
            let (target, name) = match next {
                Some(n) => {
                    let ok = if n.state == S::Landed {
                        from == S::Landing
                    } else {
                        from.is_step() && n.state.is_step() && order(n.state) >= order(from)
                    };
                    if !ok {
                        return Err(illegal(from, k));
                    }
                    (n.state, n.step.clone())
                }
                None => {
                    let t = match from {
                        S::Exploring => S::Developing,
                        S::Developing => S::Testing,
                        S::Testing => S::Review,
                        S::Review => S::Landing,
                        S::Landing => S::Landed,
                        _ => return Err(illegal(from, k)),
                    };
                    (t, String::new())
                }
            };
            w.leave(*task, StepOutcome::Succeeded);
            fx.push(Effect::ReleaseLeases { task: *task });
            if target == S::Landed {
                let t = w.tasks.get_mut(task).expect("exists");
                t.state = S::Landed;
                t.landed = Some(LandedOutcome::Merged);
                w.settle(*task);
            } else {
                w.enter(*task, target, &name, fx);
            }
        }
        E::SentBack { task, to_step, .. } => {
            let from = get(w, *task)?.state;
            if !matches!(from, S::Testing | S::Review | S::Landing) {
                return Err(illegal(from, k));
            }
            w.leave(*task, StepOutcome::SentBack);
            fx.push(Effect::ReleaseLeases { task: *task });
            w.enter(*task, S::Developing, to_step, fx);
        }
        E::ExplorationRequested { task, to_step, .. } => {
            let from = get(w, *task)?.state;
            // From exploring: the plan critic sends a plan back before develop starts.
            if !matches!(from, S::Exploring | S::Developing) {
                return Err(illegal(from, k));
            }
            w.leave(*task, StepOutcome::ExplorationRequested);
            fx.push(Effect::ReleaseLeases { task: *task });
            w.tasks.get_mut(task).expect("exists").explore_returns += 1;
            w.enter(*task, S::Exploring, to_step, fx); // no failure charged
        }
        E::HeldBehind { task, blocker, .. } => {
            let from = get(w, *task)?.state;
            get(w, *blocker)?;
            if !matches!(from, S::Exploring | S::Developing) {
                return Err(illegal(from, k));
            }
            if let Some(path) = would_cycle(w, *task, *blocker) {
                return Err(ReduceError::BlockerCycle(path));
            }
            if w.leave(*task, StepOutcome::Superseded) {
                fx.push(Effect::StopStepHost { task: *task });
            }
            fx.push(Effect::ReleaseLeases { task: *task });
            w.waits.remove(task);
            let t = w.tasks.get_mut(task).expect("exists");
            t.blockers.insert(*blocker);
            t.needed.insert(*blocker);
            t.state = S::Queued;
        }
        E::ExploreAnyway { task, step } => {
            let t = get(w, *task)?;
            if t.state == S::Queued {
                w.tasks.get_mut(task).expect("exists").force_explore = true;
            } else if t.state.is_step() && t.route.is_some_and(Route::skipped_exploring) {
                if w.leave(*task, StepOutcome::Superseded) {
                    fx.push(Effect::StopStepHost { task: *task });
                }
                fx.push(Effect::ReleaseLeases { task: *task });
                w.waits.remove(task);
                w.tasks.get_mut(task).expect("exists").route = Some(Route::ExploreAnyway);
                w.enter(*task, S::Exploring, step, fx);
            } else {
                return Err(illegal(t.state, k));
            }
        }
        E::QuestionAsked { task, question } | E::ReviewCapped { task, question } => {
            let from = get(w, *task)?.state;
            // The pipeline's own card at the review round cap is raised from review only.
            let allowed = if matches!(k, E::ReviewCapped { .. }) {
                from == S::Review
            } else {
                matches!(from, S::Exploring | S::Developing | S::Testing | S::Landing)
            };
            if !allowed {
                return Err(illegal(from, k));
            }
            w.leave(*task, StepOutcome::Asked);
            fx.push(Effect::ReleaseLeases { task: *task });
            w.waits.remove(task);
            let id = DecisionId(w.next_decision);
            w.next_decision += 1;
            w.decisions.insert(
                id,
                Decision {
                    id,
                    task: *task,
                    question: question.clone(),
                    answer: None,
                },
            );
            let t = w.tasks.get_mut(task).expect("exists");
            t.state = S::NeedsAttention;
            t.decision = Some(id);
            fx.push(Effect::AskOwner {
                task: *task,
                decision: id,
            });
        }
        E::Answered {
            task,
            decision,
            answer,
            step,
        } => {
            let t = get(w, *task)?;
            if t.state != S::NeedsAttention {
                return Err(illegal(t.state, k));
            }
            if t.decision != Some(*decision) {
                return Err(ReduceError::StaleAnswer);
            }
            w.decisions
                .get_mut(decision)
                .ok_or(ReduceError::StaleAnswer)?
                .answer = Some(answer.clone());
            w.tasks.get_mut(task).expect("exists").decision = None;
            // A step the task has run as an exploring step is entered as one (the owner
            // reopened an explorer's close); anything else resumes developing.
            let target = if !step.is_empty()
                && w.step_runs
                    .values()
                    .any(|r| r.task == *task && r.step == S::Exploring && r.name == *step)
            {
                S::Exploring
            } else {
                S::Developing
            };
            w.enter(*task, target, step, fx);
        }
        E::ReviewCapAccepted {
            task,
            decision,
            answer,
            next,
        } => {
            let t = get(w, *task)?;
            // Onward only: review or later, never back and never straight to landed.
            if t.state != S::NeedsAttention
                || !next.state.is_step()
                || order(next.state) < order(S::Review)
            {
                return Err(illegal(t.state, k));
            }
            if t.decision != Some(*decision) {
                return Err(ReduceError::StaleAnswer);
            }
            w.decisions
                .get_mut(decision)
                .ok_or(ReduceError::StaleAnswer)?
                .answer = Some(answer.clone());
            w.tasks.get_mut(task).expect("exists").decision = None;
            w.enter(*task, next.state, &next.step, fx);
        }
        E::StepFailed {
            task,
            reason,
            class,
            cause,
        } => {
            let from = get(w, *task)?.state;
            if !from.is_step() {
                return Err(illegal(from, k));
            }
            wind_down(w, *task, StepOutcome::Failed, fx);
            let t = w.tasks.get_mut(task).expect("exists");
            t.state = S::Failed;
            t.failures += 1;
            t.failure = Some(reason.clone());
            t.failure_class = *class;
            t.failure_cause = *cause;
        }
        E::Retried { task, to, step, .. } => {
            let from = get(w, *task)?.state;
            if !(from.is_step() || matches!(from, S::NeedsAttention | S::Failed)) {
                return Err(illegal(from, k));
            }
            if !to.is_step() {
                return Err(ReduceError::BadRetryTarget(*to));
            }
            if w.leave(*task, StepOutcome::Superseded) {
                fx.push(Effect::StopStepHost { task: *task });
            }
            fx.push(Effect::ReleaseLeases { task: *task });
            w.waits.remove(task);
            w.tasks.get_mut(task).expect("exists").failure = None;
            w.tasks.get_mut(task).expect("exists").failure_class = None;
            w.tasks.get_mut(task).expect("exists").failure_cause = None;
            w.tasks.get_mut(task).expect("exists").decision = None;
            fx.push(Effect::CatchUpWithBase { task: *task });
            w.enter(*task, *to, step, fx);
        }
        E::Repinned { task, to, .. } => {
            let from = get(w, *task)?.state;
            if !(from.is_step() || matches!(from, S::NeedsAttention | S::Failed)) {
                return Err(illegal(from, k));
            }
            w.tasks.get_mut(task).expect("exists").def = to.clone();
        }
        E::Canceled {
            task,
            delete_branch,
        } => {
            let from = get(w, *task)?.state;
            // Failed is not terminal, so it can be canceled like any other non-terminal state
            // (s337): a task made obsolete while it sat failed is closed, not left failed.
            if !(matches!(
                from,
                S::Proposed | S::Deferred | S::Queued | S::NeedsAttention | S::Failed
            ) || from.is_step())
            {
                return Err(illegal(from, k));
            }
            wind_down(w, *task, StepOutcome::Canceled, fx);
            if *delete_branch {
                fx.push(Effect::DeleteBranch { task: *task });
            }
            let t = w.tasks.get_mut(task).expect("exists");
            t.state = S::Canceled;
            t.decision = None;
            t.cancel_keeps_branch = !*delete_branch;
        }
        E::ClosedNoChange { task, .. } => {
            let from = get(w, *task)?.state;
            if !(matches!(from, S::Queued | S::NeedsAttention) || from.is_step()) {
                return Err(illegal(from, k));
            }
            wind_down(w, *task, StepOutcome::Succeeded, fx);
            let t = w.tasks.get_mut(task).expect("exists");
            t.state = S::Landed;
            t.landed = Some(LandedOutcome::ClosedNoChange);
            t.decision = None;
        }
        E::Paused { task } => {
            let t = get(w, *task)?;
            if t.paused || !(matches!(t.state, S::Queued | S::NeedsAttention) || t.state.is_step())
            {
                return Err(illegal(t.state, k));
            }
            w.tasks.get_mut(task).expect("exists").paused = true;
        }
        E::Resumed { task } => {
            let t = get(w, *task)?;
            if !t.paused {
                return Err(illegal(t.state, k));
            }
            w.tasks.get_mut(task).expect("exists").paused = false;
        }
        E::WaitStarted { task, on, class } => {
            let from = get(w, *task)?.state;
            if !from.is_step() {
                return Err(illegal(from, k));
            }
            let since = w.now;
            w.waits.insert(
                *task,
                Wait {
                    task: *task,
                    on: on.clone(),
                    class: class.clone(),
                    since,
                },
            );
        }
        E::WaitEnded { task } => {
            get(w, *task)?;
            if w.waits.remove(task).is_none() {
                return Err(ReduceError::NoSuchWait);
            }
        }
        E::BlockerAdded { task, blocker } => {
            let from = get(w, *task)?.state;
            get(w, *blocker)?;
            if !matches!(from, S::Proposed | S::Queued) {
                return Err(illegal(from, k));
            }
            if let Some(path) = would_cycle(w, *task, *blocker) {
                return Err(ReduceError::BlockerCycle(path));
            }
            w.tasks
                .get_mut(task)
                .expect("exists")
                .blockers
                .insert(*blocker);
            w.tasks
                .get_mut(task)
                .expect("exists")
                .needed
                .insert(*blocker);
        }
        E::BlockerRemoved { task, blocker } => {
            // A task already past queued is not pulled back: its blockers were
            // satisfied (or ignored) when it started.
            let from = get(w, *task)?.state;
            if !matches!(from, S::Proposed | S::Queued) {
                return Err(illegal(from, k));
            }
            w.tasks
                .get_mut(task)
                .expect("exists")
                .blockers
                .remove(blocker);
            w.tasks
                .get_mut(task)
                .expect("exists")
                .needed
                .remove(blocker);
        }
        E::BlockersChanged {
            task,
            released,
            added,
        } => {
            let from = get(w, *task)?.state;
            if !matches!(from, S::Proposed | S::Queued) {
                return Err(illegal(from, k));
            }
            for r in released {
                if !get(w, *task)?.blockers.contains(r) {
                    return Err(ReduceError::NotABlocker(*r));
                }
            }
            for a in added {
                get(w, *a)?;
            }
            // Change in place, and put the blockers back if a cycle refuses part-way.
            let saved = get(w, *task)?.blockers.clone();
            let saved_needed = get(w, *task)?.needed.clone();
            for r in released {
                let t = w.tasks.get_mut(task).expect("exists");
                t.blockers.remove(r);
                t.needed.remove(r);
            }
            for a in added {
                if let Some(path) = would_cycle(w, *task, *a) {
                    let t = w.tasks.get_mut(task).expect("exists");
                    t.blockers = saved;
                    t.needed = saved_needed;
                    return Err(ReduceError::BlockerCycle(path));
                }
                let t = w.tasks.get_mut(task).expect("exists");
                t.blockers.insert(*a);
                t.needed.insert(*a);
            }
        }
        E::Reopened { task, to_step, .. } => {
            let t = get(w, *task)?;
            // Only a change that was merged can have been reverted.
            if t.state != S::Landed || t.landed != Some(LandedOutcome::Merged) {
                return Err(illegal(t.state, k));
            }
            w.tasks.get_mut(task).expect("exists").landed = None;
            w.enter(*task, S::Developing, to_step, fx);
        }
        E::Revived { task } => {
            let t = get(w, *task)?;
            if t.state != S::Canceled || !t.cancel_keeps_branch {
                return Err(illegal(t.state, k));
            }
            let t = w.tasks.get_mut(task).expect("exists");
            t.state = S::Queued;
            t.decision = None;
            t.failure = None;
            // A revived task starts over in the queue order (#1273).
            t.started_at = Some(w.now);
            fx.push(Effect::CatchUpWithBase { task: *task });
        }
        E::TrackerEdited {
            task,
            title,
            body,
            priority,
        } => {
            let from = get(w, *task)?.state;
            if !(from.is_step()
                || matches!(
                    from,
                    S::Proposed | S::Deferred | S::Queued | S::NeedsAttention | S::Failed
                ))
            {
                return Err(illegal(from, k));
            }
            let t = w.tasks.get_mut(task).expect("exists");
            t.title = title.clone();
            t.body = body.clone();
            t.priority = *priority;
            // The owner's own edits (and CI watch's) arrive here; outside text after
            // approval is held back by the tracker poll, so the pin follows what is
            // applied.
            if t.approved_text.is_some() {
                t.approved_text = Some((t.title.clone(), t.body.clone()));
            }
        }
        E::ReleaseBuildCreated {
            project,
            train,
            build,
            version,
            tag,
            base_sha,
            trigger,
            previous_build,
            last_public,
            landed,
            incoming,
            log_path,
        } => {
            if !w.projects.contains_key(project) {
                return Err(ReduceError::UnknownProject(*project));
            }
            if let Some(highest) = w.highest_build(*project, train) {
                if *build <= highest {
                    return Err(ReduceError::BuildNumberTaken {
                        train: train.clone(),
                        build: *build,
                        highest,
                    });
                }
            }
            let id = w.next_release_id();
            w.next_release += 1;
            w.releases.insert(
                id,
                BuildRecord {
                    id,
                    project: *project,
                    train: train.clone(),
                    build: *build,
                    version: version.clone(),
                    tag: tag.clone(),
                    base_sha: base_sha.clone(),
                    trigger: trigger.clone(),
                    previous_build: *previous_build,
                    last_public: *last_public,
                    landed: *landed,
                    incoming: *incoming,
                    log_path: log_path.clone(),
                    ci_override: String::new(),
                    created_at: w.now,
                    steps: vec![],
                    runs: vec![],
                    artifacts: vec![],
                    notes: String::new(),
                    notes_edited: false,
                    notes_lines: vec![],
                    since_build: vec![],
                    notes_source: String::new(),
                    notes_baseline: String::new(),
                    stale_for: None,
                    outcome: None,
                    errors: vec![],
                    cancel_reason: String::new(),
                    visibility: ReleaseVisibility::Draft,
                    observed: String::new(),
                },
            );
        }
        E::ReleaseCiOverrideRecorded { reason, .. } => {
            let id = release_id(w, k)?;
            let r = w.releases.get_mut(&id).expect("found");
            r.ci_override = reason.clone();
        }
        E::ReleaseStepStarted { step, .. }
        | E::ReleaseStepDone { step, .. }
        | E::ReleaseStepFailed { step, .. }
        | E::ReleaseStepSkipped { step, .. } => {
            let id = release_id(w, k)?;
            let now = w.now;
            let r = w.releases.get_mut(&id).expect("found");
            if r.finished() {
                return Err(ReduceError::ReleaseFinished(name(k)));
            }
            let order = |event| ReduceError::StepOrder {
                step: step.clone(),
                event,
            };
            let at = r.steps.iter().position(|s| s.name == *step);
            match k {
                E::ReleaseStepStarted { .. } => {
                    if let Some(i) = at {
                        // A re-run into the same tag starts a failed step again.
                        if r.steps[i].state != ReleaseStepState::Failed {
                            return Err(order(name(k)));
                        }
                        let s = &mut r.steps[i];
                        s.state = ReleaseStepState::Started;
                        s.started_at = now;
                        s.ended_at = None;
                        s.reason = String::new();
                        return Ok(());
                    }
                    r.steps.push(ReleaseStep {
                        name: step.clone(),
                        state: ReleaseStepState::Started,
                        started_at: now,
                        ended_at: None,
                        reason: String::new(),
                    });
                }
                E::ReleaseStepSkipped { .. } => {
                    // A skipped step never ran: it may only be new.
                    if at.is_some() {
                        return Err(order(name(k)));
                    }
                    r.steps.push(ReleaseStep {
                        name: step.clone(),
                        state: ReleaseStepState::Skipped,
                        started_at: now,
                        ended_at: Some(now),
                        reason: String::new(),
                    });
                }
                _ => {
                    let Some(i) = at.filter(|i| r.steps[*i].state == ReleaseStepState::Started)
                    else {
                        return Err(order(name(k)));
                    };
                    let s = &mut r.steps[i];
                    s.ended_at = Some(now);
                    if let E::ReleaseStepFailed { reason, .. } = k {
                        s.state = ReleaseStepState::Failed;
                        s.reason = reason.clone();
                    } else {
                        s.state = ReleaseStepState::Done;
                    }
                }
            }
        }
        E::ReleaseProviderRunAttached {
            step,
            provider,
            run_id,
            url,
            ..
        } => {
            let id = release_id(w, k)?;
            let r = w.releases.get_mut(&id).expect("found");
            if r.outcome == Some(ReleaseOutcome::FailedAfterUpload) {
                // The failed jobs were run again into the same tag and draft (decision 1791):
                // the build is running again, and its draft is a draft again.
                r.outcome = None;
                r.errors.clear();
                if r.visibility == ReleaseVisibility::Failed {
                    r.visibility = ReleaseVisibility::Draft;
                }
            }
            if r.finished() {
                return Err(ReduceError::ReleaseFinished(name(k)));
            }
            r.runs.push(ReleaseProviderRun {
                step: step.clone(),
                provider: provider.clone(),
                run_id: run_id.clone(),
                url: url.clone(),
            });
        }
        E::ReleaseArtifactRecorded {
            name: n, location, ..
        } => {
            let id = release_id(w, k)?;
            let r = w.releases.get_mut(&id).expect("found");
            if r.finished() {
                return Err(ReduceError::ReleaseFinished(name(k)));
            }
            r.artifacts.push(ReleaseArtifact {
                name: n.clone(),
                location: location.clone(),
                size: 0,
                sha256: String::new(),
            });
        }
        E::ReleaseAssetRecorded {
            name: n,
            location,
            size,
            sha256,
            ..
        } => {
            let id = release_id(w, k)?;
            let r = w.releases.get_mut(&id).expect("found");
            if r.finished() {
                return Err(ReduceError::ReleaseFinished(name(k)));
            }
            // A re-run of the draft step records the same asset again: the latest wins.
            r.artifacts.retain(|a| a.name != *n);
            r.artifacts.push(ReleaseArtifact {
                name: n.clone(),
                location: location.clone(),
                size: *size,
                sha256: sha256.clone(),
            });
        }
        E::ReleaseNotesDrafted { text, .. } | E::ReleaseNotesEdited { text, .. } => {
            let id = release_id(w, k)?;
            let r = w.releases.get_mut(&id).expect("found");
            r.notes = text.clone();
            r.notes_edited = matches!(k, E::ReleaseNotesEdited { .. });
        }
        E::ReleaseNotesRecorded {
            body,
            lines,
            since_build,
            source,
            baseline,
            ..
        } => {
            let id = release_id(w, k)?;
            let r = w.releases.get_mut(&id).expect("found");
            r.notes = body.clone();
            r.notes_edited = false;
            r.notes_lines = lines.clone();
            r.since_build = since_build.clone();
            r.notes_source = source.clone();
            r.notes_baseline = baseline.clone();
            r.stale_for = None;
        }
        E::ReleaseNotesStale { public_build, .. } => {
            let id = release_id(w, k)?;
            let r = w.releases.get_mut(&id).expect("found");
            r.stale_for = Some(*public_build);
        }
        E::ReleaseOutcomeRecorded {
            outcome, errors, ..
        } => {
            let id = release_id(w, k)?;
            let r = w.releases.get_mut(&id).expect("found");
            if r.finished() {
                return Err(ReduceError::ReleaseFinished(name(k)));
            }
            r.outcome = Some(*outcome);
            r.errors = errors.clone();
        }
        E::ReleaseCancelled { reason, .. } => {
            let id = release_id(w, k)?;
            let r = w.releases.get_mut(&id).expect("found");
            if r.finished() {
                return Err(ReduceError::ReleaseFinished(name(k)));
            }
            r.outcome = Some(ReleaseOutcome::Cancelled);
            r.cancel_reason = reason.clone();
        }
        E::ReleaseVisibilityChanged {
            visibility,
            observed,
            ..
        } => {
            let id = release_id(w, k)?;
            let r = w.releases.get_mut(&id).expect("found");
            r.visibility = *visibility;
            r.observed = observed.clone();
        }
        E::IntakeDecided { .. } => {}
        E::ReleasePlanCreated {
            plan,
            project,
            train,
            members,
            version,
            action,
            ci_override,
        } => {
            if !w.projects.contains_key(project) {
                return Err(ReduceError::UnknownProject(*project));
            }
            if plan.0 <= w.next_plan || w.plans.contains_key(plan) {
                return Err(ReduceError::PlanRefused("the plan number is taken"));
            }
            if w.plans
                .values()
                .any(|p| p.project == *project && p.train == *train && p.phase.is_open())
            {
                return Err(ReduceError::PlanRefused(
                    "the train already has an open plan",
                ));
            }
            for t in members {
                if !w.tasks.contains_key(t) {
                    return Err(ReduceError::UnknownTask(*t));
                }
            }
            w.next_plan = plan.0;
            w.plans.insert(
                *plan,
                ReleasePlan {
                    id: *plan,
                    project: *project,
                    train: train.clone(),
                    version: version.clone(),
                    action: *action,
                    ci_override: ci_override.clone(),
                    members: members.iter().map(|t| (*t, false)).collect(),
                    raised: vec![],
                    card: None,
                    asked: false,
                    paused: false,
                    force: false,
                    phase: PlanPhase::Open,
                    build: None,
                },
            );
        }
        E::ReleasePlanMembersChanged {
            plan,
            added,
            dropped,
        } => {
            let p = open_plan(w, *plan)?;
            for t in added {
                if !w.tasks.contains_key(t) {
                    return Err(ReduceError::UnknownTask(*t));
                }
            }
            let p = w.plans.get_mut(&p).expect("found");
            for t in added {
                p.members.insert(*t, false);
                p.raised.retain(|x| x != t);
            }
            for t in dropped {
                if let Some(d) = p.members.get_mut(t) {
                    *d = true;
                }
            }
        }
        E::ReleasePlanCardRaised { plan, card } => {
            let id = *plan;
            let p = w.plans.get_mut(&id).ok_or(ReduceError::UnknownPlan(id))?;
            if !p.phase.is_open() || p.card.is_some() {
                return Err(ReduceError::PlanRefused("the plan cannot take a card now"));
            }
            match card.kind {
                CardKind::Member => {
                    if let Some(t) = card.task {
                        p.raised.push(t);
                    }
                }
                CardKind::AllLanded => p.asked = true,
                CardKind::Refused => p.phase = PlanPhase::Open,
            }
            p.card = Some(card.clone());
        }
        E::ReleasePlanCardAnswered { plan, answer } => {
            let id = open_plan(w, *plan)?;
            let landed = |w: &World, t: &TaskId| w.tasks.get(t).map(|x| x.state) == Some(S::Landed);
            let (card, live) = {
                let p = &w.plans[&id];
                (p.card.clone(), p.live())
            };
            let unlanded: Vec<TaskId> = live.into_iter().filter(|t| !landed(w, t)).collect();
            let p = w.plans.get_mut(&id).expect("found");
            match (answer.as_str(), card) {
                ("build", Some(c)) if c.kind == CardKind::Member => {
                    for t in unlanded {
                        p.members.insert(t, true);
                    }
                    p.force = true;
                }
                ("build", _) => {
                    p.force = true;
                    p.paused = false;
                }
                ("drop", Some(PlanCard { task: Some(t), .. })) => {
                    p.members.insert(t, true);
                }
                ("wait", Some(c)) => {
                    if c.kind != CardKind::Member {
                        p.paused = true;
                    }
                }
                _ => {
                    return Err(ReduceError::PlanRefused(
                        "that answer does not fit the card",
                    ))
                }
            }
            p.card = None;
        }
        E::ReleasePlanStarting { plan } => {
            let id = open_plan(w, *plan)?;
            let p = w.plans.get_mut(&id).expect("found");
            if p.card.is_some() {
                return Err(ReduceError::PlanRefused("a card is waiting for an answer"));
            }
            p.phase = PlanPhase::Starting;
            p.force = false;
        }
        E::ReleasePlanBuildStarted { plan, build } => {
            let p = w
                .plans
                .get_mut(plan)
                .ok_or(ReduceError::UnknownPlan(*plan))?;
            if p.phase != PlanPhase::Starting {
                return Err(ReduceError::PlanRefused("the plan is not starting"));
            }
            p.phase = PlanPhase::Closed("started".into());
            p.build = Some(*build);
            p.card = None;
        }
        E::ReleasePlanCancelled { plan, .. } => {
            let p = w
                .plans
                .get_mut(plan)
                .ok_or(ReduceError::UnknownPlan(*plan))?;
            if !p.phase.is_open() {
                return Err(ReduceError::PlanRefused("the plan is over"));
            }
            p.phase = PlanPhase::Closed("cancelled".into());
            p.card = None;
        }
        E::Tick => {}
    }
    Ok(())
}
