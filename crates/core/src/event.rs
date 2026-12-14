// SPDX-License-Identifier: GPL-3.0-or-later

use crate::*;

/// Where a task starts, and why. Chosen by the daemon from the task's
/// definition; the reducer records it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// Hash of the definition the task is pinned to from now on.
    pub def: String,
    pub step: String,
    pub state: State,
    pub route: Route,
}

/// The step that follows. `state` is its category; `Landed` ends the task.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Next {
    pub step: String,
    pub state: State,
}

/// Every input to the reducer. Time rides along in `at`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Event {
    pub at: Timestamp,
    pub kind: EventKind,
}

/// One task of a split (#1750): what the owner approved of the part.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SplitPart {
    pub title: String,
    pub body: String,
    pub priority: Priority,
    /// Indexes of earlier parts this one waits for.
    pub after: Vec<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EventKind {
    ProjectRegistered {
        project: ProjectId,
        name: String,
    },
    /// Give a registered project a new name. Its id and history stay.
    ProjectRenamed {
        project: ProjectId,
        name: String,
    },
    /// File a task. The reducer allocates its id (see [`Effect::TaskCreated`]).
    TaskFiled {
        project: ProjectId,
        title: String,
        /// The task text from the tracker. Untrusted when `trust` is `Outside`.
        body: String,
        priority: Priority,
        trust: TrustSource,
        explored: bool,
        /// `true` files it as `proposed`, waiting for the owner.
        proposed: bool,
        blockers: Vec<TaskId>,
        not_before: Option<Timestamp>,
    },
    /// File an owner-action task: a checklist only the owner can do. It starts queued and
    /// no agent is ever given it. The reducer allocates its id like `TaskFiled`.
    OwnerActionFiled {
        project: ProjectId,
        title: String,
        checklist: Vec<crate::owner_action::ActionItem>,
        blockers: Vec<TaskId>,
        /// The task's body: the filer's summary and the checklist in words (#2249). Empty in
        /// events written before it existed.
        body: String,
    },
    /// The owner ticked one checklist item by hand (an item the token could not verify).
    OwnerActionTicked {
        task: TaskId,
        item: String,
    },
    /// The owner took a tick back (#2328): the item is open again.
    OwnerActionUnticked {
        task: TaskId,
        item: String,
    },
    /// An owner-action help chat (task 2250) corrected the instructions of one checklist item:
    /// each field given replaces the item's own (`None` leaves it as it is). Every item named
    /// `item` is changed. Never a value: an item names a secret, it does not carry it.
    OwnerActionItemRevised {
        task: TaskId,
        item: String,
        how: Option<String>,
        encode: Option<String>,
        verify: Option<String>,
        /// Replaces the item's blocks whole (#2327); `None` leaves them.
        blocks: Option<Vec<crate::owner_action::ActionBlock>>,
    },
    Approved {
        task: TaskId,
    },
    /// The owner approved a proposed task whose current brief is `ready`: like `Approved`, and
    /// the task counts as explored (the brief is its plan), so it goes straight to developing.
    ApprovedRefined {
        task: TaskId,
    },
    /// The owner approved a split brief (#1750): the proposed `parent` becomes an umbrella (it
    /// ends `Canceled`, `Task::split_into` names the children) and one queued task is filed
    /// per part, with the parent's project and trust, `explored` set and approved. A part's
    /// `after` holds indexes of earlier parts it waits for.
    TaskSplit {
        parent: TaskId,
        parts: Vec<SplitPart>,
    },
    /// The refine pass's marker on a proposed task changed (`mark` is a `RefineMark` name; the
    /// empty one clears it).
    RefineMarked {
        task: TaskId,
        mark: String,
    },
    Rejected {
        task: TaskId,
    },
    /// The owner put a proposed task aside (Proposed to Deferred).
    Deferred {
        task: TaskId,
    },
    /// The owner moved a deferred task back to Proposed.
    Undeferred {
        task: TaskId,
    },
    /// A queued task was claimed. `entry` says where it starts, under which
    /// definition, and why exploring was or was not skipped. `None` is the
    /// older fixed behaviour: `exploring`, or `developing` when flagged explored.
    Admitted {
        task: TaskId,
        entry: Option<Entry>,
    },
    /// The current step finished successfully. `next` names the step that
    /// follows (its category is `state`; `Landed` ends the task). `None` is the
    /// older fixed progression through the categories.
    StepSucceeded {
        task: TaskId,
        next: Option<Next>,
    },
    /// Red tests, review changes, or a landing conflict or blame. Returns to
    /// the developing step named `to_step` (empty: the first one).
    SentBack {
        task: TaskId,
        reason: String,
        to_step: String,
    },
    /// The developing agent found the task doesn't hold up. No failure charged.
    /// Returns to the exploring step named `to_step` (empty: the first one).
    ExplorationRequested {
        task: TaskId,
        reason: String,
        to_step: String,
    },
    /// The agent reported that a task of the same project, which has not landed, must land
    /// first (#2672). The task leaves its step and waits in the queue behind `blocker`; the
    /// return to exploring is not counted.
    HeldBehind {
        task: TaskId,
        blocker: TaskId,
        reason: String,
    },
    /// "Explore anyway": the owner wants exploring after all, either before the
    /// task starts or after it skipped it. Not a failure.
    ExploreAnyway {
        task: TaskId,
        step: String,
    },
    QuestionAsked {
        task: TaskId,
        question: String,
    },
    Answered {
        task: TaskId,
        decision: DecisionId,
        answer: String,
        /// The developing step to resume in (empty: the first one).
        step: String,
    },
    /// A review at its last allowed round still asks for changes: the owner decides what
    /// happens, so the task waits on a decision card instead of failing (task 1381).
    ReviewCapped {
        task: TaskId,
        question: String,
    },
    /// The owner answered that card with "land": the review counts as passed and the task
    /// goes on to `next`.
    ReviewCapAccepted {
        task: TaskId,
        decision: DecisionId,
        answer: String,
        next: Next,
    },
    StepFailed {
        task: TaskId,
        reason: String,
        /// Whether the failure is about the code (`None`: not classified).
        class: Option<FailClass>,
        /// The typed cause set where the failure was raised (`None`: not recorded; an event
        /// from before this field decodes as `None`).
        cause: Option<FailCause>,
    },
    /// Re-enter a step. Brings the branch up to date with the base first.
    Retried {
        task: TaskId,
        to: State,
        /// The step to re-enter (empty: the first one of that category).
        step: String,
        /// The daemon retried it by itself (s247), after a failure outside the code. An event
        /// from before this field decodes as `false`: the owner's retry.
        auto: bool,
    },
    /// The task is pinned to the project's current definition instead of the one
    /// it was admitted under (decision 0206). Changes nothing else.
    Repinned {
        task: TaskId,
        from: String,
        to: String,
        /// The steps and suites that differ, for the record.
        changed: String,
    },
    Canceled {
        task: TaskId,
        delete_branch: bool,
    },
    /// Landed with no change: already fixed, or a duplicate.
    ClosedNoChange {
        task: TaskId,
        reason: String,
    },
    Paused {
        task: TaskId,
    },
    Resumed {
        task: TaskId,
    },
    WaitStarted {
        task: TaskId,
        on: String,
        /// What was waited for, for totals (see `wait_class`). Absent in old logs.
        class: Option<String>,
    },
    WaitEnded {
        task: TaskId,
    },
    BlockerAdded {
        task: TaskId,
        blocker: TaskId,
    },
    /// A blocker was withdrawn (the tracker's dependency was removed). Only a
    /// proposed or queued task takes it; a started one is not pulled back.
    BlockerRemoved {
        task: TaskId,
        blocker: TaskId,
    },
    /// The owner released some blockers of a proposed or queued task and/or
    /// added others in one step. Released ids must be current blockers.
    BlockersChanged {
        task: TaskId,
        released: Vec<TaskId>,
        added: Vec<TaskId>,
    },
    /// The base went red because of a landed change, and the daemon reverted it (decision 1401):
    /// the task goes from landed back to the developing step named `to_step` (empty: the first
    /// one), with `reason` naming the red.
    Reopened {
        task: TaskId,
        reason: String,
        to_step: String,
    },
    /// The owner put a cancelled task (whose branch was kept) back in the queue.
    Revived {
        task: TaskId,
    },
    /// The tracker, which owns a task's title, body and priority, said they
    /// changed (Part 11: authority is split). Applies in any live state. Once the owner
    /// approved the task its approved text is pinned (`Task::approved_text`): the tracker poll
    /// sends no such event for an outside issue whose text differs from the pin (the owner
    /// is alerted and a reporter note carries the new text); owner edits move the pin.
    TrackerEdited {
        task: TaskId,
        title: String,
        body: String,
        priority: Priority,
    },
    /// The owner started a testing pause for a project (#2811): the tasks of its set are
    /// fast-tracked through landing until it ends. The record itself lives in the store.
    TestingPauseStarted {
        project: ProjectId,
        pause: u64,
        by: String,
        scope: String,
        set: String,
        expires_at: Timestamp,
        reason: String,
        tasks: Vec<TaskId>,
    },
    /// A testing pause ended (#2811): `how` is `owner` (ended by hand), `expired`, or `empty`.
    TestingPauseEnded {
        project: ProjectId,
        pause: u64,
        how: String,
    },
    /// A build of a train was created. The build number is recorded before anything else
    /// happens, so it is never handed out twice: it must exceed every earlier one of the train.
    ReleaseBuildCreated {
        project: ProjectId,
        train: String,
        build: u64,
        version: String,
        tag: String,
        base_sha: String,
        trigger: String,
        previous_build: Option<u64>,
        last_public: Option<u64>,
        landed: u32,
        incoming: u32,
        log_path: String,
    },
    /// The owner's reason for starting a build though CI was not green (#2548), recorded right
    /// after `ReleaseBuildCreated` so a retry can reuse it.
    ReleaseCiOverrideRecorded {
        project: ProjectId,
        train: String,
        build: u64,
        reason: String,
    },
    ReleaseStepStarted {
        project: ProjectId,
        train: String,
        build: u64,
        step: String,
    },
    ReleaseStepDone {
        project: ProjectId,
        train: String,
        build: u64,
        step: String,
    },
    ReleaseStepFailed {
        project: ProjectId,
        train: String,
        build: u64,
        step: String,
        reason: String,
    },
    ReleaseStepSkipped {
        project: ProjectId,
        train: String,
        build: u64,
        step: String,
    },
    ReleaseProviderRunAttached {
        project: ProjectId,
        train: String,
        build: u64,
        step: String,
        provider: String,
        run_id: String,
        url: String,
    },
    ReleaseArtifactRecorded {
        project: ProjectId,
        train: String,
        build: u64,
        name: String,
        location: String,
    },
    /// An asset of the build's draft release, recorded by the `draft` step (task 1696).
    ReleaseAssetRecorded {
        project: ProjectId,
        train: String,
        build: u64,
        name: String,
        location: String,
        size: u64,
        sha256: String,
    },
    ReleaseNotesDrafted {
        project: ProjectId,
        train: String,
        build: u64,
        text: String,
    },
    ReleaseNotesEdited {
        project: ProjectId,
        train: String,
        build: u64,
        text: String,
    },
    /// Generated release notes (task 1697): the body for the draft, the lines it was made of
    /// with their ids, the monitor-only "new since build N" list and where they came from.
    ReleaseNotesRecorded {
        project: ProjectId,
        train: String,
        build: u64,
        body: String,
        lines: Vec<NoteLine>,
        since_build: Vec<String>,
        /// `agent` or `fallback`.
        source: String,
        baseline: String,
    },
    /// A build turned public after the owner edited this build's notes: they are flagged, not
    /// rewritten.
    ReleaseNotesStale {
        project: ProjectId,
        train: String,
        build: u64,
        public_build: u64,
    },
    ReleaseOutcomeRecorded {
        project: ProjectId,
        train: String,
        build: u64,
        outcome: ReleaseOutcome,
        errors: Vec<String>,
    },
    ReleaseCancelled {
        project: ProjectId,
        train: String,
        build: u64,
        reason: String,
    },
    /// The build's visibility changed, with what was observed (a draft seen published, say).
    ReleaseVisibilityChanged {
        project: ProjectId,
        train: String,
        build: u64,
        visibility: ReleaseVisibility,
        observed: String,
    },
    /// The owner decided what MASON does with an open issue that is not a task: `take` (let
    /// it in), `dismiss` (hide it) or `undismiss`. Nothing in the world changes; the log keeps
    /// it and the monitors update by push. `detail` says how (`as=queued`, a reason).
    IntakeDecided {
        project: ProjectId,
        number: u64,
        decision: String,
        by: String,
        detail: String,
    },
    /// The owner made a release plan: the tasks a build waits for (task 1700, decision 1848).
    ReleasePlanCreated {
        plan: PlanId,
        project: ProjectId,
        train: String,
        members: Vec<TaskId>,
        version: Option<String>,
        action: PlanAction,
        ci_override: Option<String>,
    },
    /// Members added to and dropped from an open plan.
    ReleasePlanMembersChanged {
        plan: PlanId,
        added: Vec<TaskId>,
        dropped: Vec<TaskId>,
    },
    /// The plan has a question for the owner.
    ReleasePlanCardRaised {
        plan: PlanId,
        card: PlanCard,
    },
    /// The owner's answer: `drop`, `wait`, `build`.
    ReleasePlanCardAnswered {
        plan: PlanId,
        answer: String,
    },
    /// The plan is about to start its build; written before the start so two looks cannot
    /// start two builds.
    ReleasePlanStarting {
        plan: PlanId,
    },
    /// The build the plan started.
    ReleasePlanBuildStarted {
        plan: PlanId,
        build: u64,
    },
    ReleasePlanCancelled {
        plan: PlanId,
        reason: String,
    },
    /// Time passing, so not-before times can elapse.
    Tick,
}

/// What the reducer asks the outside world to do. Effects run on workers and
/// report back as new events.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Effect {
    TaskCreated {
        task: TaskId,
    },
    StartStep {
        task: TaskId,
        step: State,
        run: StepRunId,
        attempt: u32,
    },
    StopStepHost {
        task: TaskId,
    },
    ReleaseLeases {
        task: TaskId,
    },
    CatchUpWithBase {
        task: TaskId,
    },
    DeleteBranch {
        task: TaskId,
    },
    AskOwner {
        task: TaskId,
        decision: DecisionId,
    },
    /// A queued task became claimable.
    WakeScheduler {
        task: TaskId,
    },
}
