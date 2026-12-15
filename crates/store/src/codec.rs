// SPDX-License-Identifier: GPL-3.0-or-later

//! Text encoding of events for the log. Hand-written so `mason-core` stays
//! dependency-free. Fields are tab-separated; strings escape `\`, tab, CR, LF.

use mason_core::*;
use std::str::Split;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodecError(pub String);

fn err<T>(m: impl Into<String>) -> Result<T, CodecError> {
    Err(CodecError(m.into()))
}

pub(crate) fn esc(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' => o.push_str("\\\\"),
            '\t' => o.push_str("\\t"),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            c => o.push(c),
        }
    }
    o
}

pub(crate) fn unesc(s: &str) -> Result<String, CodecError> {
    let mut o = String::with_capacity(s.len());
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c != '\\' {
            o.push(c);
            continue;
        }
        match it.next() {
            Some('\\') => o.push('\\'),
            Some('t') => o.push('\t'),
            Some('n') => o.push('\n'),
            Some('r') => o.push('\r'),
            other => return err(format!("bad escape {other:?}")),
        }
    }
    Ok(o)
}

#[derive(Default)]
struct W(Vec<String>);

impl W {
    fn s(&mut self, v: &str) -> &mut Self {
        self.0.push(esc(v));
        self
    }
    fn n(&mut self, v: u64) -> &mut Self {
        self.0.push(v.to_string());
        self
    }
    fn b(&mut self, v: bool) -> &mut Self {
        self.0.push(if v { "1" } else { "0" }.into());
        self
    }
    fn word(&mut self, v: &str) -> &mut Self {
        self.0.push(v.into());
        self
    }
    fn ts(&mut self, v: Option<Timestamp>) -> &mut Self {
        self.0.push(v.map_or("-".into(), |t| t.0.to_string()));
        self
    }
    fn ids(&mut self, v: &[TaskId]) -> &mut Self {
        self.0.push(
            v.iter()
                .map(|t| t.0.to_string())
                .collect::<Vec<_>>()
                .join(","),
        );
        self
    }
    fn opt_n(&mut self, v: Option<u64>) -> &mut Self {
        self.0.push(v.map_or("-".into(), |n| n.to_string()));
        self
    }
    fn list(&mut self, v: &[String]) -> &mut Self {
        self.n(v.len() as u64);
        for x in v {
            self.s(x);
        }
        self
    }
    fn key(&mut self, project: &ProjectId, train: &str, build: u64) -> &mut Self {
        self.n(project.0).s(train).n(build)
    }
    fn out(&self) -> String {
        self.0.join("\t")
    }
}

struct R<'a>(Split<'a, char>);

impl R<'_> {
    fn raw(&mut self) -> Result<&str, CodecError> {
        self.0
            .next()
            .ok_or_else(|| CodecError("missing field".into()))
    }
    fn s(&mut self) -> Result<String, CodecError> {
        unesc(self.raw()?)
    }
    fn n(&mut self) -> Result<u64, CodecError> {
        self.raw()?
            .parse()
            .map_err(|_| CodecError("bad number".into()))
    }
    fn b(&mut self) -> Result<bool, CodecError> {
        match self.raw()? {
            "1" => Ok(true),
            "0" => Ok(false),
            o => err(format!("bad bool {o:?}")),
        }
    }
    fn ts(&mut self) -> Result<Option<Timestamp>, CodecError> {
        match self.raw()? {
            "-" => Ok(None),
            n => n
                .parse()
                .map(|v| Some(Timestamp(v)))
                .map_err(|_| CodecError("bad ts".into())),
        }
    }
    fn ids(&mut self) -> Result<Vec<TaskId>, CodecError> {
        let r = self.raw()?;
        if r.is_empty() {
            return Ok(vec![]);
        }
        r.split(',')
            .map(|x| {
                x.parse()
                    .map(TaskId)
                    .map_err(|_| CodecError("bad id".into()))
            })
            .collect()
    }
    fn opt_n(&mut self) -> Result<Option<u64>, CodecError> {
        match self.raw()? {
            "-" => Ok(None),
            n => n
                .parse()
                .map(Some)
                .map_err(|_| CodecError("bad number".into())),
        }
    }
    fn list(&mut self) -> Result<Vec<String>, CodecError> {
        let n = self.n()?;
        (0..n).map(|_| self.s()).collect()
    }
    fn key(&mut self) -> Result<(ProjectId, String, u64), CodecError> {
        Ok((ProjectId(self.n()?), self.s()?, self.n()?))
    }
    /// Is there another field? (Newer fields trail older payloads.)
    fn more(&self) -> bool {
        self.0.clone().next().is_some()
    }
    /// A trailing string field that older payloads don't have.
    fn opt_s(&mut self) -> Result<String, CodecError> {
        match self.0.next() {
            Some(x) => unesc(x),
            None => Ok(String::new()),
        }
    }
    fn done(&mut self) -> Result<(), CodecError> {
        // A newer build may have added fields at the end: ignore them (#2376). Unknown kinds
        // are still refused; they would leave the world wrong.
        Ok(())
    }
}

pub fn state_name(s: State) -> &'static str {
    match s {
        State::Proposed => "proposed",
        State::Queued => "queued",
        State::Exploring => "exploring",
        State::Developing => "developing",
        State::Testing => "testing",
        State::Review => "review",
        State::Landing => "landing",
        State::NeedsAttention => "needs_attention",
        State::Failed => "failed",
        State::Canceled => "canceled",
        State::Landed => "landed",
        State::Deferred => "deferred",
    }
}

fn state_from(s: &str) -> Result<State, CodecError> {
    State::ALL
        .into_iter()
        .find(|x| state_name(*x) == s)
        .ok_or_else(|| CodecError(format!("bad state {s:?}")))
}

pub(crate) fn priority_name(p: Priority) -> &'static str {
    match p {
        Priority::Urgent => "urgent",
        Priority::High => "high",
        Priority::Normal => "normal",
        Priority::Low => "low",
    }
}

fn priority_from(s: &str) -> Result<Priority, CodecError> {
    [
        Priority::Urgent,
        Priority::High,
        Priority::Normal,
        Priority::Low,
    ]
    .into_iter()
    .find(|p| priority_name(*p) == s)
    .ok_or_else(|| CodecError(format!("bad priority {s:?}")))
}

fn trust_name(t: TrustSource) -> &'static str {
    match t {
        TrustSource::Owner => "owner",
        TrustSource::OwnerAgent => "owner_agent",
        TrustSource::Outside => "outside",
    }
}

fn trust_from(s: &str) -> Result<TrustSource, CodecError> {
    [
        TrustSource::Owner,
        TrustSource::OwnerAgent,
        TrustSource::Outside,
    ]
    .into_iter()
    .find(|t| trust_name(*t) == s)
    .ok_or_else(|| CodecError(format!("bad trust {s:?}")))
}

/// Returns `(kind, payload)`. The timestamp is stored in its own column.
pub fn encode(k: &EventKind) -> (&'static str, String) {
    use EventKind::*;
    let mut w = W::default();
    let kind = match k {
        ProjectRegistered { project, name } => {
            w.n(project.0).s(name);
            "project_registered"
        }
        ProjectRenamed { project, name } => {
            w.n(project.0).s(name);
            "project_renamed"
        }
        TaskFiled {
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
            w.n(project.0)
                .s(title)
                .word(priority_name(*priority))
                .word(trust_name(*trust))
                .b(*explored)
                .b(*proposed)
                .ids(blockers)
                .ts(*not_before)
                .s(body); // last, so logs written before bodies existed still decode
            "task_filed"
        }
        OwnerActionFiled {
            project,
            title,
            checklist,
            blockers,
            body,
        } => {
            w.n(project.0)
                .s(title)
                .ids(blockers)
                .list(&owner_action::items_to_fields(checklist))
                .s(body)
                // last, so logs written before blocks (#2327) still decode
                .s(&owner_action::items_blocks_json(checklist));
            "owner_action_filed"
        }
        OwnerActionTicked { task, item } => {
            w.n(task.0).s(item);
            "owner_action_ticked"
        }
        OwnerActionUnticked { task, item } => {
            w.n(task.0).s(item);
            "owner_action_unticked"
        }
        OwnerActionItemRevised {
            task,
            item,
            how,
            encode,
            verify,
            blocks,
        } => {
            let one = |o: &Option<String>| o.iter().cloned().collect::<Vec<_>>();
            w.n(task.0)
                .s(item)
                .list(&one(how))
                .list(&one(encode))
                .list(&one(verify))
                // last, so logs written before blocks (#2327) still decode; empty is `None`
                .s(&blocks
                    .as_deref()
                    .map(owner_action::blocks_to_json)
                    .unwrap_or_default());
            "owner_action_item_revised"
        }
        Approved { task } => {
            w.n(task.0);
            "approved"
        }
        ApprovedRefined { task } => {
            w.n(task.0);
            "approved_refined"
        }
        TaskSplit { parent, parts } => {
            w.n(parent.0).n(parts.len() as u64);
            for p in parts {
                let after: Vec<TaskId> = p.after.iter().map(|a| TaskId(*a as u64)).collect();
                w.s(&p.title)
                    .word(priority_name(p.priority))
                    .ids(&after)
                    .s(&p.body);
            }
            "task_split"
        }
        RefineMarked { task, mark } => {
            w.n(task.0).s(mark);
            "refine_marked"
        }
        Rejected { task } => {
            w.n(task.0);
            "rejected"
        }
        Deferred { task } => {
            w.n(task.0);
            "deferred"
        }
        Undeferred { task } => {
            w.n(task.0);
            "undeferred"
        }
        Admitted { task, entry } => {
            w.n(task.0);
            if let Some(e) = entry {
                w.s(&e.def)
                    .s(&e.step)
                    .word(state_name(e.state))
                    .word(e.route.name());
            }
            "admitted"
        }
        StepSucceeded { task, next } => {
            w.n(task.0);
            if let Some(n) = next {
                w.s(&n.step).word(state_name(n.state));
            }
            "step_succeeded"
        }
        SentBack {
            task,
            reason,
            to_step,
        } => {
            w.n(task.0).s(reason).s(to_step);
            "sent_back"
        }
        ExplorationRequested {
            task,
            reason,
            to_step,
        } => {
            w.n(task.0).s(reason).s(to_step);
            "exploration_requested"
        }
        HeldBehind {
            task,
            blocker,
            reason,
        } => {
            w.n(task.0).n(blocker.0).s(reason);
            "held_behind"
        }
        ExploreAnyway { task, step } => {
            w.n(task.0).s(step);
            "explore_anyway"
        }
        QuestionAsked { task, question } => {
            w.n(task.0).s(question);
            "question_asked"
        }
        Answered {
            task,
            decision,
            answer,
            step,
        } => {
            w.n(task.0).n(decision.0).s(answer).s(step);
            "answered"
        }
        ReviewCapped { task, question } => {
            w.n(task.0).s(question);
            "review_capped"
        }
        ReviewCapAccepted {
            task,
            decision,
            answer,
            next,
        } => {
            w.n(task.0)
                .n(decision.0)
                .s(answer)
                .s(&next.step)
                .word(state_name(next.state));
            "review_cap_accepted"
        }
        StepFailed {
            task,
            reason,
            class,
            cause,
        } => {
            w.n(task.0).s(reason);
            // The class field stays empty when only a cause follows it.
            if class.is_some() || cause.is_some() {
                w.word(class.map_or("", |c| c.name()));
            }
            if let Some(c) = cause {
                w.word(&c.name());
            }
            "step_failed"
        }
        Retried {
            task,
            to,
            step,
            auto,
        } => {
            w.n(task.0).word(state_name(*to)).s(step);
            if *auto {
                w.word("auto");
            }
            "retried"
        }
        Canceled {
            task,
            delete_branch,
        } => {
            w.n(task.0).b(*delete_branch);
            "canceled"
        }
        ClosedNoChange { task, reason } => {
            w.n(task.0).s(reason);
            "closed_no_change"
        }
        Paused { task } => {
            w.n(task.0);
            "paused"
        }
        Resumed { task } => {
            w.n(task.0);
            "resumed"
        }
        WaitStarted { task, on, class } => {
            w.n(task.0).s(on).s(class.as_deref().unwrap_or(""));
            "wait_started"
        }
        WaitEnded { task } => {
            w.n(task.0);
            "wait_ended"
        }
        BlockerAdded { task, blocker } => {
            w.n(task.0).n(blocker.0);
            "blocker_added"
        }
        BlockerRemoved { task, blocker } => {
            w.n(task.0).n(blocker.0);
            "blocker_removed"
        }
        BlockersChanged {
            task,
            released,
            added,
        } => {
            w.n(task.0).ids(released).ids(added);
            "blockers_changed"
        }
        Repinned {
            task,
            from,
            to,
            changed,
        } => {
            w.n(task.0).s(from).s(to).s(changed);
            "repinned"
        }
        Reopened {
            task,
            reason,
            to_step,
        } => {
            w.n(task.0).s(reason).s(to_step);
            "reopened"
        }
        Revived { task } => {
            w.n(task.0);
            "revived"
        }
        TestingPauseStarted {
            project,
            pause,
            by,
            scope,
            set,
            expires_at,
            reason,
            tasks,
        } => {
            w.n(project.0)
                .n(*pause)
                .s(by)
                .s(scope)
                .s(set)
                .n(expires_at.0)
                .s(reason)
                .ids(tasks);
            "testing_pause_started"
        }
        TestingPauseEnded {
            project,
            pause,
            how,
        } => {
            w.n(project.0).n(*pause).s(how);
            "testing_pause_ended"
        }
        TrackerEdited {
            task,
            title,
            body,
            priority,
        } => {
            w.n(task.0).s(title).s(body).s(priority_name(*priority));
            "tracker_edited"
        }
        ReleaseBuildCreated {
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
            w.key(project, train, *build)
                .s(version)
                .s(tag)
                .s(base_sha)
                .s(trigger)
                .opt_n(*previous_build)
                .opt_n(*last_public)
                .n(u64::from(*landed))
                .n(u64::from(*incoming))
                .s(log_path);
            "release_build_created"
        }
        ReleaseCiOverrideRecorded {
            project,
            train,
            build,
            reason,
        } => {
            w.key(project, train, *build).s(reason);
            "release_ci_override_recorded"
        }
        ReleaseStepStarted {
            project,
            train,
            build,
            step,
        } => {
            w.key(project, train, *build).s(step);
            "release_step_started"
        }
        ReleaseStepDone {
            project,
            train,
            build,
            step,
        } => {
            w.key(project, train, *build).s(step);
            "release_step_done"
        }
        ReleaseStepFailed {
            project,
            train,
            build,
            step,
            reason,
        } => {
            w.key(project, train, *build).s(step).s(reason);
            "release_step_failed"
        }
        ReleaseStepSkipped {
            project,
            train,
            build,
            step,
        } => {
            w.key(project, train, *build).s(step);
            "release_step_skipped"
        }
        ReleaseProviderRunAttached {
            project,
            train,
            build,
            step,
            provider,
            run_id,
            url,
        } => {
            w.key(project, train, *build)
                .s(step)
                .s(provider)
                .s(run_id)
                .s(url);
            "release_provider_run_attached"
        }
        ReleaseArtifactRecorded {
            project,
            train,
            build,
            name,
            location,
        } => {
            w.key(project, train, *build).s(name).s(location);
            "release_artifact_recorded"
        }
        ReleaseAssetRecorded {
            project,
            train,
            build,
            name,
            location,
            size,
            sha256,
        } => {
            w.key(project, train, *build)
                .s(name)
                .s(location)
                .n(*size)
                .s(sha256);
            "release_asset_recorded"
        }
        ReleaseNotesDrafted {
            project,
            train,
            build,
            text,
        } => {
            w.key(project, train, *build).s(text);
            "release_notes_drafted"
        }
        ReleaseNotesEdited {
            project,
            train,
            build,
            text,
        } => {
            w.key(project, train, *build).s(text);
            "release_notes_edited"
        }
        ReleaseNotesRecorded {
            project,
            train,
            build,
            body,
            lines,
            since_build,
            source,
            baseline,
        } => {
            w.key(project, train, *build).s(body).n(lines.len() as u64);
            for l in lines {
                w.s(&l.section).s(&l.text).list(&l.ids);
            }
            w.list(since_build).s(source).s(baseline);
            "release_notes_recorded"
        }
        ReleaseNotesStale {
            project,
            train,
            build,
            public_build,
        } => {
            w.key(project, train, *build).n(*public_build);
            "release_notes_stale"
        }
        ReleaseOutcomeRecorded {
            project,
            train,
            build,
            outcome,
            errors,
        } => {
            w.key(project, train, *build)
                .word(outcome.name())
                .list(errors);
            "release_outcome_recorded"
        }
        ReleaseCancelled {
            project,
            train,
            build,
            reason,
        } => {
            w.key(project, train, *build).s(reason);
            "release_cancelled"
        }
        ReleaseVisibilityChanged {
            project,
            train,
            build,
            visibility,
            observed,
        } => {
            w.key(project, train, *build)
                .word(visibility.name())
                .s(observed);
            "release_visibility_changed"
        }
        IntakeDecided {
            project,
            number,
            decision,
            by,
            detail,
        } => {
            w.n(project.0).n(*number).s(decision).s(by).s(detail);
            "intake_decided"
        }
        ReleasePlanCreated {
            plan,
            project,
            train,
            members,
            version,
            action,
            ci_override,
        } => {
            w.n(plan.0)
                .n(project.0)
                .s(train)
                .ids(members)
                .s(version.as_deref().unwrap_or(""))
                .word(action.name())
                .s(ci_override.as_deref().unwrap_or(""));
            "release_plan_created"
        }
        ReleasePlanMembersChanged {
            plan,
            added,
            dropped,
        } => {
            w.n(plan.0).ids(added).ids(dropped);
            "release_plan_members_changed"
        }
        ReleasePlanCardRaised { plan, card } => {
            w.n(plan.0)
                .word(card.kind.name())
                .opt_n(card.task.map(|t| t.0))
                .s(&card.question);
            "release_plan_card_raised"
        }
        ReleasePlanCardAnswered { plan, answer } => {
            w.n(plan.0).word(answer);
            "release_plan_card_answered"
        }
        ReleasePlanStarting { plan } => {
            w.n(plan.0);
            "release_plan_starting"
        }
        ReleasePlanBuildStarted { plan, build } => {
            w.n(plan.0).n(*build);
            "release_plan_build_started"
        }
        ReleasePlanCancelled { plan, reason } => {
            w.n(plan.0).s(reason);
            "release_plan_cancelled"
        }
        Tick => "tick",
    };
    (kind, w.out())
}

/// Every event kind name [`decode`] understands, sorted. A runtime records this (with its schema
/// version) so a rollback can tell whether it can read a database; a test checks it against the
/// decode match and the encoder's samples.
pub fn kinds() -> &'static [&'static str] {
    &[
        "admitted",
        "answered",
        "approved",
        "approved_refined",
        "blocker_added",
        "blocker_removed",
        "blockers_changed",
        "canceled",
        "closed_no_change",
        "deferred",
        "exploration_requested",
        "explore_anyway",
        "held_behind",
        "intake_decided",
        "owner_action_filed",
        "owner_action_item_revised",
        "owner_action_ticked",
        "owner_action_unticked",
        "paused",
        "project_registered",
        "project_renamed",
        "question_asked",
        "refine_marked",
        "rejected",
        "release_artifact_recorded",
        "release_asset_recorded",
        "release_build_created",
        "release_cancelled",
        "release_ci_override_recorded",
        "release_notes_drafted",
        "release_notes_edited",
        "release_notes_recorded",
        "release_notes_stale",
        "release_outcome_recorded",
        "release_plan_build_started",
        "release_plan_cancelled",
        "release_plan_card_answered",
        "release_plan_card_raised",
        "release_plan_created",
        "release_plan_members_changed",
        "release_plan_starting",
        "release_provider_run_attached",
        "release_step_done",
        "release_step_failed",
        "release_step_skipped",
        "release_step_started",
        "release_visibility_changed",
        "reopened",
        "repinned",
        "resumed",
        "retried",
        "review_cap_accepted",
        "review_capped",
        "revived",
        "sent_back",
        "step_failed",
        "step_succeeded",
        "task_filed",
        "task_split",
        "testing_pause_ended",
        "testing_pause_started",
        "tick",
        "tracker_edited",
        "undeferred",
        "wait_ended",
        "wait_started",
    ]
}

pub fn decode(kind: &str, payload: &str) -> Result<EventKind, CodecError> {
    use EventKind::*;
    let mut r = R(payload.split('\t'));
    let t = |r: &mut R| r.n().map(TaskId);
    let ev = match kind {
        "project_registered" => ProjectRegistered {
            project: ProjectId(r.n()?),
            name: r.s()?,
        },
        "intake_decided" => IntakeDecided {
            project: ProjectId(r.n()?),
            number: r.n()?,
            decision: r.s()?,
            by: r.s()?,
            detail: r.s()?,
        },
        "project_renamed" => ProjectRenamed {
            project: ProjectId(r.n()?),
            name: r.s()?,
        },
        "task_filed" => TaskFiled {
            project: ProjectId(r.n()?),
            title: r.s()?,
            priority: priority_from(r.raw()?)?,
            trust: trust_from(r.raw()?)?,
            explored: r.b()?,
            proposed: r.b()?,
            blockers: r.ids()?,
            not_before: r.ts()?,
            body: r.opt_s()?,
        },
        "owner_action_filed" => {
            let project = ProjectId(r.n()?);
            let title = r.s()?;
            let blockers = r.ids()?;
            let f = r.list()?;
            let mut checklist = owner_action::items_from_fields(&f)
                .ok_or_else(|| CodecError("bad owner action checklist".into()))?;
            let body = r.opt_s()?;
            let blocks = r.opt_s()?;
            owner_action::items_set_blocks(&mut checklist, &blocks)
                .ok_or_else(|| CodecError("bad owner action blocks".into()))?;
            OwnerActionFiled {
                project,
                title,
                blockers,
                checklist,
                body,
            }
        }
        "owner_action_ticked" => OwnerActionTicked {
            task: t(&mut r)?,
            item: r.s()?,
        },
        "owner_action_unticked" => OwnerActionUnticked {
            task: t(&mut r)?,
            item: r.s()?,
        },
        "owner_action_item_revised" => {
            let task = t(&mut r)?;
            let item = r.s()?;
            let mut one = || -> Result<Option<String>, CodecError> {
                let l = r.list()?;
                if l.len() > 1 {
                    return Err(CodecError("a revised field holds at most one text".into()));
                }
                Ok(l.into_iter().next())
            };
            let how = one()?;
            let encode = one()?;
            let verify = one()?;
            let blocks = match r.opt_s()?.as_str() {
                "" => None,
                j => Some(
                    owner_action::blocks_from_json(j)
                        .ok_or_else(|| CodecError("bad owner action blocks".into()))?,
                ),
            };
            OwnerActionItemRevised {
                task,
                item,
                how,
                encode,
                verify,
                blocks,
            }
        }
        "approved" => Approved { task: t(&mut r)? },
        "approved_refined" => ApprovedRefined { task: t(&mut r)? },
        "task_split" => {
            let parent = t(&mut r)?;
            let n = r.n()?;
            let mut parts = vec![];
            for _ in 0..n {
                parts.push(SplitPart {
                    title: r.s()?,
                    priority: priority_from(r.raw()?)?,
                    after: r.ids()?.into_iter().map(|a| a.0 as usize).collect(),
                    body: r.s()?,
                });
            }
            TaskSplit { parent, parts }
        }
        "refine_marked" => RefineMarked {
            task: t(&mut r)?,
            mark: r.s()?,
        },
        "rejected" => Rejected { task: t(&mut r)? },
        "deferred" => Deferred { task: t(&mut r)? },
        "undeferred" => Undeferred { task: t(&mut r)? },
        "admitted" => {
            let task = t(&mut r)?;
            let entry = if r.more() {
                let def = r.s()?;
                let step = r.s()?;
                let state = state_from(r.raw()?)?;
                let route =
                    Route::from_name(r.raw()?).ok_or_else(|| CodecError("bad route".into()))?;
                Some(Entry {
                    def,
                    step,
                    state,
                    route,
                })
            } else {
                None
            };
            Admitted { task, entry }
        }
        "step_succeeded" => {
            let task = t(&mut r)?;
            let next = if r.more() {
                let step = r.s()?;
                Some(Next {
                    step,
                    state: state_from(r.raw()?)?,
                })
            } else {
                None
            };
            StepSucceeded { task, next }
        }
        "sent_back" => SentBack {
            task: t(&mut r)?,
            reason: r.s()?,
            to_step: r.opt_s()?,
        },
        "exploration_requested" => ExplorationRequested {
            task: t(&mut r)?,
            reason: r.s()?,
            to_step: r.opt_s()?,
        },
        "held_behind" => HeldBehind {
            task: t(&mut r)?,
            blocker: t(&mut r)?,
            reason: r.s()?,
        },
        "explore_anyway" => ExploreAnyway {
            task: t(&mut r)?,
            step: r.s()?,
        },
        "question_asked" => QuestionAsked {
            task: t(&mut r)?,
            question: r.s()?,
        },
        "answered" => Answered {
            task: t(&mut r)?,
            decision: DecisionId(r.n()?),
            answer: r.s()?,
            step: r.opt_s()?,
        },
        "review_capped" => ReviewCapped {
            task: t(&mut r)?,
            question: r.s()?,
        },
        "review_cap_accepted" => ReviewCapAccepted {
            task: t(&mut r)?,
            decision: DecisionId(r.n()?),
            answer: r.s()?,
            next: Next {
                step: r.s()?,
                state: state_from(r.raw()?)?,
            },
        },
        "step_failed" => StepFailed {
            task: t(&mut r)?,
            reason: r.s()?,
            class: FailClass::parse(&r.opt_s()?),
            cause: FailCause::parse(&r.opt_s()?),
        },
        "retried" => Retried {
            task: t(&mut r)?,
            to: state_from(r.raw()?)?,
            step: r.opt_s()?,
            auto: r.opt_s()? == "auto",
        },
        "canceled" => Canceled {
            task: t(&mut r)?,
            delete_branch: r.b()?,
        },
        "closed_no_change" => ClosedNoChange {
            task: t(&mut r)?,
            reason: r.s()?,
        },
        "paused" => Paused { task: t(&mut r)? },
        "resumed" => Resumed { task: t(&mut r)? },
        "wait_started" => WaitStarted {
            task: t(&mut r)?,
            on: r.s()?,
            class: Some(r.opt_s()?).filter(|c| !c.is_empty()),
        },
        "wait_ended" => WaitEnded { task: t(&mut r)? },
        "blocker_added" => BlockerAdded {
            task: t(&mut r)?,
            blocker: t(&mut r)?,
        },
        "blocker_removed" => BlockerRemoved {
            task: t(&mut r)?,
            blocker: t(&mut r)?,
        },
        "blockers_changed" => BlockersChanged {
            task: t(&mut r)?,
            released: r.ids()?,
            added: r.ids()?,
        },
        "repinned" => Repinned {
            task: t(&mut r)?,
            from: r.s()?,
            to: r.s()?,
            changed: r.s()?,
        },
        "revived" => Revived { task: t(&mut r)? },
        "reopened" => Reopened {
            task: t(&mut r)?,
            reason: r.s()?,
            to_step: r.s()?,
        },
        "testing_pause_started" => TestingPauseStarted {
            project: ProjectId(r.n()?),
            pause: r.n()?,
            by: r.s()?,
            scope: r.s()?,
            set: r.s()?,
            expires_at: Timestamp(r.n()?),
            reason: r.s()?,
            tasks: r.ids()?,
        },
        "testing_pause_ended" => TestingPauseEnded {
            project: ProjectId(r.n()?),
            pause: r.n()?,
            how: r.s()?,
        },
        "tracker_edited" => TrackerEdited {
            task: t(&mut r)?,
            title: r.s()?,
            body: r.s()?,
            priority: priority_from(&r.s()?)?,
        },
        "release_build_created" => {
            let (project, train, build) = r.key()?;
            ReleaseBuildCreated {
                project,
                train,
                build,
                version: r.s()?,
                tag: r.s()?,
                base_sha: r.s()?,
                trigger: r.s()?,
                previous_build: r.opt_n()?,
                last_public: r.opt_n()?,
                landed: u32::try_from(r.n()?).map_err(|_| CodecError("bad count".into()))?,
                incoming: u32::try_from(r.n()?).map_err(|_| CodecError("bad count".into()))?,
                log_path: r.s()?,
            }
        }
        "release_ci_override_recorded" => {
            let (project, train, build) = r.key()?;
            ReleaseCiOverrideRecorded {
                project,
                train,
                build,
                reason: r.s()?,
            }
        }
        "release_step_started" => {
            let (project, train, build) = r.key()?;
            ReleaseStepStarted {
                project,
                train,
                build,
                step: r.s()?,
            }
        }
        "release_step_done" => {
            let (project, train, build) = r.key()?;
            ReleaseStepDone {
                project,
                train,
                build,
                step: r.s()?,
            }
        }
        "release_step_failed" => {
            let (project, train, build) = r.key()?;
            ReleaseStepFailed {
                project,
                train,
                build,
                step: r.s()?,
                reason: r.s()?,
            }
        }
        "release_step_skipped" => {
            let (project, train, build) = r.key()?;
            ReleaseStepSkipped {
                project,
                train,
                build,
                step: r.s()?,
            }
        }
        "release_provider_run_attached" => {
            let (project, train, build) = r.key()?;
            ReleaseProviderRunAttached {
                project,
                train,
                build,
                step: r.s()?,
                provider: r.s()?,
                run_id: r.s()?,
                url: r.s()?,
            }
        }
        "release_artifact_recorded" => {
            let (project, train, build) = r.key()?;
            ReleaseArtifactRecorded {
                project,
                train,
                build,
                name: r.s()?,
                location: r.s()?,
            }
        }
        "release_asset_recorded" => {
            let (project, train, build) = r.key()?;
            ReleaseAssetRecorded {
                project,
                train,
                build,
                name: r.s()?,
                location: r.s()?,
                size: r.n()?,
                sha256: r.s()?,
            }
        }
        "release_notes_drafted" => {
            let (project, train, build) = r.key()?;
            ReleaseNotesDrafted {
                project,
                train,
                build,
                text: r.s()?,
            }
        }
        "release_notes_edited" => {
            let (project, train, build) = r.key()?;
            ReleaseNotesEdited {
                project,
                train,
                build,
                text: r.s()?,
            }
        }
        "release_notes_recorded" => {
            let (project, train, build) = r.key()?;
            let body = r.s()?;
            let n = r.n()?;
            let mut lines = vec![];
            for _ in 0..n {
                lines.push(NoteLine {
                    section: r.s()?,
                    text: r.s()?,
                    ids: r.list()?,
                });
            }
            ReleaseNotesRecorded {
                project,
                train,
                build,
                body,
                lines,
                since_build: r.list()?,
                source: r.s()?,
                baseline: r.s()?,
            }
        }
        "release_notes_stale" => {
            let (project, train, build) = r.key()?;
            ReleaseNotesStale {
                project,
                train,
                build,
                public_build: r.n()?,
            }
        }
        "release_outcome_recorded" => {
            let (project, train, build) = r.key()?;
            ReleaseOutcomeRecorded {
                project,
                train,
                build,
                outcome: ReleaseOutcome::from_name(r.raw()?)
                    .ok_or_else(|| CodecError("bad outcome".into()))?,
                errors: r.list()?,
            }
        }
        "release_cancelled" => {
            let (project, train, build) = r.key()?;
            ReleaseCancelled {
                project,
                train,
                build,
                reason: r.s()?,
            }
        }
        "release_visibility_changed" => {
            let (project, train, build) = r.key()?;
            ReleaseVisibilityChanged {
                project,
                train,
                build,
                visibility: ReleaseVisibility::from_name(r.raw()?)
                    .ok_or_else(|| CodecError("bad visibility".into()))?,
                observed: r.s()?,
            }
        }
        "release_plan_created" => {
            let opt = |s: String| Some(s).filter(|s| !s.is_empty());
            ReleasePlanCreated {
                plan: PlanId(r.n()?),
                project: ProjectId(r.n()?),
                train: r.s()?,
                members: r.ids()?,
                version: opt(r.s()?),
                action: PlanAction::from_name(r.raw()?)
                    .ok_or_else(|| CodecError("bad plan action".into()))?,
                ci_override: opt(r.s()?),
            }
        }
        "release_plan_members_changed" => ReleasePlanMembersChanged {
            plan: PlanId(r.n()?),
            added: r.ids()?,
            dropped: r.ids()?,
        },
        "release_plan_card_raised" => ReleasePlanCardRaised {
            plan: PlanId(r.n()?),
            card: PlanCard {
                kind: CardKind::from_name(r.raw()?)
                    .ok_or_else(|| CodecError("bad card kind".into()))?,
                task: r.opt_n()?.map(TaskId),
                question: r.s()?,
            },
        },
        "release_plan_card_answered" => ReleasePlanCardAnswered {
            plan: PlanId(r.n()?),
            answer: r.raw()?.to_string(),
        },
        "release_plan_starting" => ReleasePlanStarting {
            plan: PlanId(r.n()?),
        },
        "release_plan_build_started" => ReleasePlanBuildStarted {
            plan: PlanId(r.n()?),
            build: r.n()?,
        },
        "release_plan_cancelled" => ReleasePlanCancelled {
            plan: PlanId(r.n()?),
            reason: r.s()?,
        },
        "tick" => {
            // The only event with no fields; its payload is empty.
            // Fields a newer build appended are ignored, as in `done`.
            return Ok(Tick);
        }
        other => return err(format!("unknown event kind {other:?}")),
    };
    r.done()?;
    Ok(ev)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn samples() -> Vec<EventKind> {
        use EventKind::*;
        let nasty = "tab\there\nnew\\line\r\u{1F600} ünï";
        let t = TaskId(7);
        vec![
            ProjectRegistered {
                project: ProjectId(1),
                name: nasty.into(),
            },
            ProjectRenamed {
                project: ProjectId(1),
                name: nasty.into(),
            },
            TaskFiled {
                project: ProjectId(1),
                title: nasty.into(),
                body: format!("body {nasty}"),
                priority: Priority::Urgent,
                trust: TrustSource::OwnerAgent,
                explored: true,
                proposed: false,
                blockers: vec![TaskId(1), TaskId(30)],
                not_before: Some(Timestamp(99)),
            },
            TaskFiled {
                project: ProjectId(2),
                title: String::new(),
                body: String::new(),
                priority: Priority::Low,
                trust: TrustSource::Outside,
                explored: false,
                proposed: true,
                blockers: vec![],
                not_before: None,
            },
            OwnerActionFiled {
                project: ProjectId(1),
                title: nasty.into(),
                checklist: vec![owner_action::ActionItem {
                    name: nasty.into(),
                    scope: owner_action::ActionScope::Env("prod".into()),
                    how: nasty.into(),
                    encode: String::new(),
                    verify: nasty.into(),
                    blocks: vec![
                        owner_action::ActionBlock::Text { text: nasty.into() },
                        owner_action::ActionBlock::Command {
                            run: nasty.into(),
                            host: "marmot".into(),
                            dir: String::new(),
                        },
                        owner_action::ActionBlock::Edit {
                            file: "~/a.toml".into(),
                            content: nasty.into(),
                            action: owner_action::EditAction::Replace,
                        },
                        owner_action::ActionBlock::Content {
                            label: String::new(),
                            text: nasty.into(),
                        },
                    ],
                }],
                blockers: vec![TaskId(2)],
                body: nasty.into(),
            },
            OwnerActionTicked {
                task: t,
                item: nasty.into(),
            },
            OwnerActionUnticked {
                task: t,
                item: nasty.into(),
            },
            OwnerActionItemRevised {
                task: t,
                item: nasty.into(),
                how: Some(nasty.into()),
                encode: None,
                verify: Some(String::new()),
                blocks: Some(vec![owner_action::ActionBlock::Text { text: nasty.into() }]),
            },
            Approved { task: t },
            ApprovedRefined { task: t },
            RefineMarked {
                task: t,
                mark: nasty.into(),
            },
            TaskSplit {
                parent: t,
                parts: vec![
                    SplitPart {
                        title: nasty.into(),
                        body: nasty.into(),
                        priority: Priority::Normal,
                        after: vec![],
                    },
                    SplitPart {
                        title: "b".into(),
                        body: String::new(),
                        priority: Priority::High,
                        after: vec![0],
                    },
                ],
            },
            Rejected { task: t },
            Deferred { task: t },
            Undeferred { task: t },
            Admitted {
                task: t,
                entry: None,
            },
            Admitted {
                task: t,
                entry: Some(Entry {
                    def: "abc123".into(),
                    step: nasty.into(),
                    state: State::Developing,
                    route: Route::Clarity,
                }),
            },
            StepSucceeded {
                task: t,
                next: None,
            },
            StepSucceeded {
                task: t,
                next: Some(Next {
                    step: "test-fast".into(),
                    state: State::Testing,
                }),
            },
            StepSucceeded {
                task: t,
                next: Some(Next {
                    step: String::new(),
                    state: State::Landed,
                }),
            },
            SentBack {
                task: t,
                reason: nasty.into(),
                to_step: "develop".into(),
            },
            ExplorationRequested {
                task: t,
                reason: String::new(),
                to_step: String::new(),
            },
            HeldBehind {
                task: t,
                blocker: TaskId(2),
                reason: "needs #2".into(),
            },
            ExploreAnyway {
                task: t,
                step: "explore".into(),
            },
            QuestionAsked {
                task: t,
                question: nasty.into(),
            },
            Answered {
                task: t,
                decision: DecisionId(3),
                answer: nasty.into(),
                step: "develop".into(),
            },
            StepFailed {
                task: t,
                reason: nasty.into(),
                class: None,
                cause: None,
            },
            StepFailed {
                task: t,
                reason: nasty.into(),
                class: None,
                cause: Some(FailCause::Timeout { queue_pct: 70 }),
            },
            StepFailed {
                task: t,
                reason: nasty.into(),
                class: Some(FailClass::Outside),
                cause: Some(FailCause::HostLost),
            },
            ReviewCapped {
                task: t,
                question: nasty.into(),
            },
            ReviewCapAccepted {
                task: t,
                decision: DecisionId(3),
                answer: nasty.into(),
                next: Next {
                    step: "land".into(),
                    state: State::Landing,
                },
            },
            Retried {
                task: t,
                to: State::Review,
                step: "review".into(),
                auto: false,
            },
            Retried {
                task: t,
                to: State::Testing,
                step: "test".into(),
                auto: true,
            },
            Canceled {
                task: t,
                delete_branch: true,
            },
            ClosedNoChange {
                task: t,
                reason: nasty.into(),
            },
            Paused { task: t },
            Resumed { task: t },
            WaitStarted {
                task: t,
                on: nasty.into(),
                class: Some(nasty.into()),
            },
            WaitEnded { task: t },
            BlockerAdded {
                task: t,
                blocker: TaskId(2),
            },
            BlockerRemoved {
                task: t,
                blocker: TaskId(2),
            },
            BlockersChanged {
                task: t,
                released: vec![TaskId(2), TaskId(3)],
                added: vec![],
            },
            Repinned {
                task: t,
                from: "a".into(),
                to: nasty.into(),
                changed: "steps: x\nsuites: y".into(),
            },
            Revived { task: t },
            Reopened {
                task: t,
                reason: "red\ton the base\n".into(),
                to_step: "develop".into(),
            },
            TestingPauseStarted {
                project: ProjectId(1),
                pause: 3,
                by: "owner".into(),
                scope: "landing".into(),
                set: "waiting".into(),
                expires_at: Timestamp(99),
                reason: nasty.into(),
                tasks: vec![TaskId(2), TaskId(3)],
            },
            TestingPauseEnded {
                project: ProjectId(1),
                pause: 3,
                how: "owner".into(),
            },
            TrackerEdited {
                task: t,
                title: nasty.into(),
                body: "line\ntwo\t".into(),
                priority: Priority::High,
            },
            ReleaseBuildCreated {
                project: ProjectId(1),
                train: nasty.into(),
                build: 4,
                version: "3.0.4".into(),
                tag: nasty.into(),
                base_sha: "abc".into(),
                trigger: nasty.into(),
                previous_build: Some(3),
                last_public: None,
                landed: 2,
                incoming: 0,
                log_path: nasty.into(),
            },
            ReleaseCiOverrideRecorded {
                project: ProjectId(1),
                train: nasty.into(),
                build: 4,
                reason: nasty.into(),
            },
            ReleaseStepStarted {
                project: ProjectId(1),
                train: "app".into(),
                build: 4,
                step: nasty.into(),
            },
            ReleaseStepDone {
                project: ProjectId(1),
                train: "app".into(),
                build: 4,
                step: "gate".into(),
            },
            ReleaseStepFailed {
                project: ProjectId(1),
                train: "app".into(),
                build: 4,
                step: "gate".into(),
                reason: nasty.into(),
            },
            ReleaseStepSkipped {
                project: ProjectId(1),
                train: "app".into(),
                build: 4,
                step: "bump".into(),
            },
            ReleaseProviderRunAttached {
                project: ProjectId(1),
                train: "app".into(),
                build: 4,
                step: "build".into(),
                provider: "github".into(),
                run_id: nasty.into(),
                url: nasty.into(),
            },
            ReleaseArtifactRecorded {
                project: ProjectId(1),
                train: "app".into(),
                build: 4,
                name: nasty.into(),
                location: nasty.into(),
            },
            ReleaseAssetRecorded {
                project: ProjectId(1),
                train: "app".into(),
                build: 4,
                name: nasty.into(),
                location: nasty.into(),
                size: 99,
                sha256: "ab".repeat(32),
            },
            ReleaseNotesDrafted {
                project: ProjectId(1),
                train: "app".into(),
                build: 4,
                text: format!("notes {nasty}"),
            },
            ReleaseNotesEdited {
                project: ProjectId(1),
                train: "app".into(),
                build: 4,
                text: String::new(),
            },
            ReleaseNotesRecorded {
                project: ProjectId(1),
                train: "app".into(),
                build: 4,
                body: format!("body {nasty}"),
                lines: vec![NoteLine {
                    section: "fixed".into(),
                    text: format!("line {nasty}"),
                    ids: vec!["#12".into(), "abc1234".into()],
                }],
                since_build: vec![format!("new {nasty}")],
                source: "agent".into(),
                baseline: "v1.0-b3".into(),
            },
            ReleaseNotesStale {
                project: ProjectId(1),
                train: "app".into(),
                build: 4,
                public_build: 3,
            },
            ReleaseOutcomeRecorded {
                project: ProjectId(1),
                train: "app".into(),
                build: 4,
                outcome: ReleaseOutcome::FailedAfterUpload,
                errors: vec![nasty.into(), String::new()],
            },
            ReleaseOutcomeRecorded {
                project: ProjectId(1),
                train: "app".into(),
                build: 5,
                outcome: ReleaseOutcome::Ready,
                errors: vec![],
            },
            ReleaseCancelled {
                project: ProjectId(1),
                train: "app".into(),
                build: 4,
                reason: nasty.into(),
            },
            ReleaseVisibilityChanged {
                project: ProjectId(1),
                train: "app".into(),
                build: 4,
                visibility: ReleaseVisibility::Public,
                observed: nasty.into(),
            },
            IntakeDecided {
                project: ProjectId(1),
                number: 12,
                decision: "dismiss".into(),
                by: nasty.into(),
                detail: nasty.into(),
            },
            ReleasePlanCreated {
                plan: PlanId(2),
                project: ProjectId(1),
                train: "app".into(),
                members: vec![TaskId(3), TaskId(4)],
                version: Some("1.2.3".into()),
                action: PlanAction::Ask,
                ci_override: Some(nasty.into()),
            },
            ReleasePlanCreated {
                plan: PlanId(3),
                project: ProjectId(1),
                train: "app".into(),
                members: vec![],
                version: None,
                action: PlanAction::Start,
                ci_override: None,
            },
            ReleasePlanMembersChanged {
                plan: PlanId(2),
                added: vec![TaskId(5)],
                dropped: vec![],
            },
            ReleasePlanCardRaised {
                plan: PlanId(2),
                card: PlanCard {
                    kind: CardKind::Member,
                    task: Some(TaskId(4)),
                    question: nasty.into(),
                },
            },
            ReleasePlanCardAnswered {
                plan: PlanId(2),
                answer: "drop".into(),
            },
            ReleasePlanStarting { plan: PlanId(2) },
            ReleasePlanBuildStarted {
                plan: PlanId(2),
                build: 7,
            },
            ReleasePlanCancelled {
                plan: PlanId(2),
                reason: nasty.into(),
            },
            Tick,
        ]
    }

    /// No wildcard arm: a new `EventKind` variant fails to compile here until
    /// it is listed, which is the reminder to add a sample to `samples()`.
    fn every_variant_is_listed(k: &EventKind) {
        match k {
            EventKind::ProjectRegistered { .. } => {}
            EventKind::ProjectRenamed { .. } => {}
            EventKind::TaskFiled { .. } => {}
            EventKind::OwnerActionFiled { .. } => {}
            EventKind::OwnerActionTicked { .. } => {}
            EventKind::OwnerActionUnticked { .. } => {}
            EventKind::OwnerActionItemRevised { .. } => {}
            EventKind::Approved { .. } => {}
            EventKind::ApprovedRefined { .. } => {}
            EventKind::RefineMarked { .. } => {}
            EventKind::TaskSplit { .. } => {}
            EventKind::Rejected { .. } => {}
            EventKind::Deferred { .. } => {}
            EventKind::Undeferred { .. } => {}
            EventKind::Admitted { .. } => {}
            EventKind::StepSucceeded { .. } => {}
            EventKind::SentBack { .. } => {}
            EventKind::ExplorationRequested { .. } => {}
            EventKind::HeldBehind { .. } => {}
            EventKind::ExploreAnyway { .. } => {}
            EventKind::QuestionAsked { .. } => {}
            EventKind::Answered { .. } => {}
            EventKind::ReviewCapped { .. } => {}
            EventKind::ReviewCapAccepted { .. } => {}
            EventKind::StepFailed { .. } => {}
            EventKind::Retried { .. } => {}
            EventKind::Repinned { .. } => {}
            EventKind::Canceled { .. } => {}
            EventKind::ClosedNoChange { .. } => {}
            EventKind::Paused { .. } => {}
            EventKind::Resumed { .. } => {}
            EventKind::WaitStarted { .. } => {}
            EventKind::WaitEnded { .. } => {}
            EventKind::BlockerAdded { .. } => {}
            EventKind::BlockerRemoved { .. } => {}
            EventKind::BlockersChanged { .. } => {}
            EventKind::Reopened { .. } => {}
            EventKind::Revived { .. } => {}
            EventKind::TestingPauseStarted { .. } => {}
            EventKind::TestingPauseEnded { .. } => {}
            EventKind::TrackerEdited { .. } => {}
            EventKind::ReleaseBuildCreated { .. } => {}
            EventKind::ReleaseCiOverrideRecorded { .. } => {}
            EventKind::ReleaseStepStarted { .. } => {}
            EventKind::ReleaseStepDone { .. } => {}
            EventKind::ReleaseStepFailed { .. } => {}
            EventKind::ReleaseStepSkipped { .. } => {}
            EventKind::ReleaseProviderRunAttached { .. } => {}
            EventKind::ReleaseArtifactRecorded { .. } => {}
            EventKind::ReleaseAssetRecorded { .. } => {}
            EventKind::ReleaseNotesDrafted { .. } => {}
            EventKind::ReleaseNotesEdited { .. } => {}
            EventKind::ReleaseNotesRecorded { .. } => {}
            EventKind::ReleaseNotesStale { .. } => {}
            EventKind::ReleaseOutcomeRecorded { .. } => {}
            EventKind::ReleaseCancelled { .. } => {}
            EventKind::ReleaseVisibilityChanged { .. } => {}
            EventKind::IntakeDecided { .. } => {}
            EventKind::ReleasePlanCreated { .. } => {}
            EventKind::ReleasePlanMembersChanged { .. } => {}
            EventKind::ReleasePlanCardRaised { .. } => {}
            EventKind::ReleasePlanCardAnswered { .. } => {}
            EventKind::ReleasePlanStarting { .. } => {}
            EventKind::ReleasePlanBuildStarted { .. } => {}
            EventKind::ReleasePlanCancelled { .. } => {}
            EventKind::Tick => {}
        }
    }

    /// The source of `EventKind`, read so the expected variant count is
    /// derived from the enum itself and never edited by hand.
    const EVENT_SOURCE: &str = include_str!("../../core/src/event.rs");

    /// The variant names declared in the `EventKind` enum of `src`: the
    /// lines indented four spaces that start with a capital letter.
    fn declared_variants(src: &str) -> Vec<String> {
        let body = src
            .split("pub enum EventKind {")
            .nth(1)
            .expect("EventKind enum");
        let body = body.split("\n}\n").next().expect("enum end");
        body.lines()
            .filter(|l| {
                l.starts_with("    ") && l[4..].starts_with(|c: char| c.is_ascii_uppercase())
            })
            .map(|l| l[4..].chars().take_while(|c| c.is_alphanumeric()).collect())
            .collect()
    }

    /// Declared variants that no sample in `all` has.
    fn variants_without_sample(src: &str, all: &[EventKind]) -> Vec<String> {
        let have: std::collections::BTreeSet<String> = all
            .iter()
            .map(|k| {
                format!("{k:?}")
                    .chars()
                    .take_while(|c| c.is_alphanumeric())
                    .collect()
            })
            .collect();
        declared_variants(src)
            .into_iter()
            .filter(|v| !have.contains(v))
            .collect()
    }

    #[test]
    fn a_sample_list_missing_a_variant_fails_with_its_name() {
        let mut all = samples();
        assert!(!declared_variants(EVENT_SOURCE).is_empty());
        all.retain(|k| !matches!(k, EventKind::Tick));
        assert_eq!(variants_without_sample(EVENT_SOURCE, &all), ["Tick"]);
    }

    #[test]
    fn a_new_declared_variant_needs_a_sample() {
        let src = "pub enum EventKind {\n    Tick,\n    Brand { a: u8 },\n}\n";
        let missing = variants_without_sample(src, &[EventKind::Tick]);
        assert_eq!(missing, ["Brand"]);
    }

    #[test]
    fn every_event_kind_round_trips() {
        let all = samples();
        all.iter().for_each(every_variant_is_listed);
        let missing = variants_without_sample(EVENT_SOURCE, &all);
        assert!(
            missing.is_empty(),
            "no sample for EventKind variant(s) {missing:?}"
        );
        for k in all {
            let (kind, payload) = encode(&k);
            assert!(!payload.contains('\n'), "payload is one line");
            assert_eq!(decode(kind, &payload).unwrap(), k, "{kind}");
        }
    }

    #[test]
    fn kinds_covers_every_sample_and_only_decodable_names() {
        let list = kinds();
        assert!(list.windows(2).all(|w| w[0] < w[1]), "sorted, no repeats");
        for k in samples() {
            let (kind, _) = encode(&k);
            assert!(list.contains(&kind), "kinds() misses {kind}");
        }
        for name in list {
            // An empty payload may fail for a missing field, but never as an unknown kind.
            if let Err(e) = decode(name, "") {
                assert!(
                    !e.0.contains("unknown event kind"),
                    "{name} is listed but unknown"
                );
            }
        }
    }

    #[test]
    fn an_extra_trailing_field_is_ignored_but_an_unknown_kind_is_not() {
        let (kind, payload) = encode(&samples().remove(0));
        let with_extra = format!("{payload}\tfuture");
        assert_eq!(
            decode(kind, &with_extra).unwrap(),
            decode(kind, &payload).unwrap()
        );
        assert_eq!(decode("tick", "x").unwrap(), EventKind::Tick);
        let e = decode("from_the_future", "").unwrap_err();
        assert!(e.0.contains("unknown event kind"), "{}", e.0);
    }

    #[test]
    fn a_task_filed_payload_from_before_bodies_still_decodes() {
        let old = "1\tfirst\tnormal\towner\t0\t0\t\t-";
        match decode("task_filed", old).unwrap() {
            EventKind::TaskFiled { title, body, .. } => {
                assert_eq!((title.as_str(), body.as_str()), ("first", ""))
            }
            e => panic!("{e:?}"),
        }
    }

    /// An `owner_action_filed` written before the body field (#2249) still decodes, with an
    /// empty body.
    #[test]
    fn an_owner_action_filed_payload_from_before_bodies_still_decodes() {
        let k = EventKind::OwnerActionFiled {
            project: ProjectId(1),
            title: "keys".into(),
            checklist: vec![owner_action::ActionItem {
                name: "A".into(),
                scope: owner_action::ActionScope::Manual,
                how: "h".into(),
                encode: String::new(),
                verify: String::new(),
                blocks: vec![],
            }],
            blockers: vec![],
            body: String::new(),
        };
        let (kind, payload) = encode(&k);
        // Two empty trailing fields: the body and the blocks.
        let old = payload
            .strip_suffix("\t\t")
            .expect("the empty body and blocks are the last fields");
        assert_eq!(decode(kind, old).unwrap(), k);
    }

    /// Lines written before blocks (#2327) decode with none: a filing without the blocks field
    /// and a revision without it.
    #[test]
    fn owner_action_lines_from_before_blocks_still_decode() {
        let item = owner_action::ActionItem {
            name: "A".into(),
            scope: owner_action::ActionScope::Manual,
            how: "h".into(),
            encode: String::new(),
            verify: String::new(),
            blocks: vec![],
        };
        let k = EventKind::OwnerActionFiled {
            project: ProjectId(1),
            title: "keys".into(),
            checklist: vec![item.clone()],
            blockers: vec![],
            body: "b".into(),
        };
        let (kind, payload) = encode(&k);
        let old = payload.strip_suffix('\t').expect("blocks trail the body");
        assert_eq!(decode(kind, old).unwrap(), k);
        let with = EventKind::OwnerActionFiled {
            project: ProjectId(1),
            title: "keys".into(),
            checklist: vec![owner_action::ActionItem {
                blocks: vec![owner_action::ActionBlock::Command {
                    run: "ls \"x\"\n".into(),
                    host: String::new(),
                    dir: "~/d".into(),
                }],
                ..item
            }],
            blockers: vec![],
            body: "b".into(),
        };
        let (kind, payload) = encode(&with);
        assert_eq!(decode(kind, &payload).unwrap(), with);
        let rev = EventKind::OwnerActionItemRevised {
            task: TaskId(3),
            item: "A".into(),
            how: Some("x".into()),
            encode: None,
            verify: None,
            blocks: None,
        };
        let (kind, payload) = encode(&rev);
        let old = payload.strip_suffix('\t').expect("blocks are last");
        assert_eq!(decode(kind, old).unwrap(), rev);
    }

    #[test]
    fn garbage_is_rejected_not_panicked_on() {
        for (k, p) in [
            ("nope", ""),
            ("approved", ""),
            ("approved", "x"),
            ("sent_back", "1\tbad\\q"),
            ("retried", "1\tflying"),
            ("task_filed", "1\tt\tnormal\towner\t2\t0\t\t-"),
            // (Fields past the ones a build knows are ignored since #2376, not garbage.)
        ] {
            assert!(decode(k, p).is_err(), "{k} {p:?}");
        }
    }
}
