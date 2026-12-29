// SPDX-License-Identifier: GPL-3.0-or-later

//! World snapshots: the whole reduced `World` at one sequence number, so a start replays
//! only the events after it. A snapshot is a cache of a replay and never the truth: one
//! whose reducer hash is not this build's, that is past the log, or that does not decode,
//! is ignored and the log is replayed in full. `Store::verify` compares a snapshot with a
//! full replay.
//!
//! The format is hand-written because the core types carry no serde. Every record is
//! destructured exhaustively, so a field added to a core type stops this file compiling
//! until it is written and read here (and the build-time hash of this file changes).

use mason_core::owner_action::{ActionBlock, ActionItem, ActionScope, EditAction};
use mason_core::*;
use mason_engine::{World, WorldCounters};
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::{BTreeMap, BTreeSet};

const MAGIC: &[u8; 4] = b"MSW1";

/// The hash of the sources a snapshot depends on (see `build.rs`): another build, another hash.
pub fn reducer_hash() -> &'static str {
    env!("MASON_REDUCER_HASH")
}

/// A snapshot that did not decode. Never surfaces as a store error.
#[derive(Debug)]
pub struct Bad;

type R<T> = Result<T, Bad>;

fn checksum(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in bytes {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

#[derive(Default)]
struct W(Vec<u8>);

impl W {
    fn u8(&mut self, v: u8) {
        self.0.push(v);
    }
    fn bool(&mut self, v: bool) {
        self.u8(u8::from(v));
    }
    fn u64(&mut self, v: u64) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn u32(&mut self, v: u32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn str(&mut self, s: &str) {
        self.u64(s.len() as u64);
        self.0.extend_from_slice(s.as_bytes());
    }
    fn opt<T>(&mut self, v: &Option<T>, f: impl FnOnce(&mut W, &T)) {
        match v {
            Some(x) => {
                self.u8(1);
                f(self, x);
            }
            None => self.u8(0),
        }
    }
    fn seq<T>(&mut self, n: usize, items: impl Iterator<Item = T>, mut f: impl FnMut(&mut W, T)) {
        self.u64(n as u64);
        for i in items {
            f(self, i);
        }
    }
}

struct Rd<'a>(&'a [u8]);

impl Rd<'_> {
    fn take(&mut self, n: usize) -> R<&[u8]> {
        if self.0.len() < n {
            return Err(Bad);
        }
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        Ok(a)
    }
    fn u8(&mut self) -> R<u8> {
        Ok(self.take(1)?[0])
    }
    fn bool(&mut self) -> R<bool> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(Bad),
        }
    }
    fn u64(&mut self) -> R<u64> {
        Ok(u64::from_le_bytes(
            self.take(8)?.try_into().map_err(|_| Bad)?,
        ))
    }
    fn u32(&mut self) -> R<u32> {
        Ok(u32::from_le_bytes(
            self.take(4)?.try_into().map_err(|_| Bad)?,
        ))
    }
    fn len(&mut self) -> R<usize> {
        let n = self.u64()? as usize;
        // Every element takes at least one byte, so a longer count is corrupt.
        if n > self.0.len() {
            return Err(Bad);
        }
        Ok(n)
    }
    fn str(&mut self) -> R<String> {
        let n = self.len()?;
        String::from_utf8(self.take(n)?.to_vec()).map_err(|_| Bad)
    }
    fn opt<T>(&mut self, f: impl FnOnce(&mut Self) -> R<T>) -> R<Option<T>> {
        match self.u8()? {
            0 => Ok(None),
            1 => Ok(Some(f(self)?)),
            _ => Err(Bad),
        }
    }
    fn vec<T>(&mut self, mut f: impl FnMut(&mut Self) -> R<T>) -> R<Vec<T>> {
        let n = self.len()?;
        (0..n).map(|_| f(self)).collect()
    }
}

macro_rules! tagged {
    ($enc:ident, $dec:ident, $ty:ty, $($v:path => $n:expr),* $(,)?) => {
        fn $enc(w: &mut W, v: &$ty) {
            w.u8(match v { $($v => $n),* });
        }
        fn $dec(r: &mut Rd) -> R<$ty> {
            match r.u8()? { $($n => Ok($v),)* _ => Err(Bad) }
        }
    };
}

tagged!(enc_state, dec_state, State,
    State::Proposed => 0, State::Queued => 1, State::Exploring => 2, State::Developing => 3,
    State::Testing => 4, State::Review => 5, State::Landing => 6, State::NeedsAttention => 7,
    State::Failed => 8, State::Canceled => 9, State::Landed => 10, State::Deferred => 11);
tagged!(enc_priority, dec_priority, Priority,
    Priority::Urgent => 0, Priority::High => 1, Priority::Normal => 2, Priority::Low => 3);
tagged!(enc_trust, dec_trust, TrustSource,
    TrustSource::Owner => 0, TrustSource::OwnerAgent => 1, TrustSource::Outside => 2);
tagged!(enc_landed, dec_landed, LandedOutcome,
    LandedOutcome::Merged => 0, LandedOutcome::ClosedNoChange => 1);
tagged!(enc_route, dec_route, Route,
    Route::Explore => 0, Route::Flag => 1, Route::Clarity => 2, Route::Classifier => 3,
    Route::ExploreAnyway => 4);
tagged!(enc_refine, dec_refine, RefineMark,
    RefineMark::Refining => 0, RefineMark::NeedsOwner => 1, RefineMark::Refined => 2,
    RefineMark::SplitProposed => 3);
tagged!(enc_class, dec_class, FailClass, FailClass::Code => 0, FailClass::Outside => 1);
tagged!(enc_outcome, dec_outcome, StepOutcome,
    StepOutcome::Succeeded => 0, StepOutcome::SentBack => 1, StepOutcome::Failed => 2,
    StepOutcome::Asked => 3, StepOutcome::ExplorationRequested => 4,
    StepOutcome::Superseded => 5, StepOutcome::Canceled => 6);
tagged!(enc_vis, dec_vis, ReleaseVisibility,
    ReleaseVisibility::Draft => 0, ReleaseVisibility::Public => 1,
    ReleaseVisibility::Superseded => 2, ReleaseVisibility::Discarded => 3,
    ReleaseVisibility::Failed => 4);
tagged!(enc_rout, dec_rout, ReleaseOutcome,
    ReleaseOutcome::Ready => 0, ReleaseOutcome::FailedBeforeUpload => 1,
    ReleaseOutcome::FailedAfterUpload => 2, ReleaseOutcome::Unconfirmed => 3,
    ReleaseOutcome::Cancelled => 4);
tagged!(enc_rstep, dec_rstep, ReleaseStepState,
    ReleaseStepState::Started => 0, ReleaseStepState::Done => 1, ReleaseStepState::Failed => 2,
    ReleaseStepState::Skipped => 3);
tagged!(enc_paction, dec_paction, PlanAction, PlanAction::Start => 0, PlanAction::Ask => 1);
tagged!(enc_ckind, dec_ckind, CardKind,
    CardKind::Member => 0, CardKind::AllLanded => 1, CardKind::Refused => 2);
tagged!(enc_edit, dec_edit, EditAction, EditAction::Add => 0, EditAction::Replace => 1);

fn enc_cause(w: &mut W, c: &FailCause) {
    match c {
        FailCause::Timeout { queue_pct } => {
            w.u8(0);
            w.u8(*queue_pct);
        }
        FailCause::HostLost => w.u8(1),
        FailCause::HostStart => w.u8(2),
        FailCause::ApiUnreachable => w.u8(3),
        FailCause::GitRemote => w.u8(4),
        FailCause::NoResult => w.u8(5),
        FailCause::HostRefusal => w.u8(6),
        FailCause::Network => w.u8(7),
        FailCause::CheckNoResult => w.u8(8),
        FailCause::LandingService => w.u8(9),
        FailCause::RedRounds => w.u8(10),
        FailCause::Review => w.u8(11),
        FailCause::Weakening => w.u8(12),
        FailCause::AgentError => w.u8(13),
        FailCause::CodeOther => w.u8(14),
        FailCause::BaseRed => w.u8(15),
        FailCause::Tampered => w.u8(16),
        FailCause::MemoryLimit => w.u8(17),
    }
}

fn dec_cause(r: &mut Rd) -> R<FailCause> {
    Ok(match r.u8()? {
        0 => FailCause::Timeout { queue_pct: r.u8()? },
        1 => FailCause::HostLost,
        2 => FailCause::HostStart,
        3 => FailCause::ApiUnreachable,
        4 => FailCause::GitRemote,
        5 => FailCause::NoResult,
        6 => FailCause::HostRefusal,
        7 => FailCause::Network,
        8 => FailCause::CheckNoResult,
        9 => FailCause::LandingService,
        10 => FailCause::RedRounds,
        11 => FailCause::Review,
        12 => FailCause::Weakening,
        13 => FailCause::AgentError,
        14 => FailCause::CodeOther,
        15 => FailCause::BaseRed,
        16 => FailCause::Tampered,
        17 => FailCause::MemoryLimit,
        _ => return Err(Bad),
    })
}

fn enc_ids(w: &mut W, s: &BTreeSet<TaskId>) {
    w.seq(s.len(), s.iter(), |w, t| w.u64(t.0));
}

fn dec_ids(r: &mut Rd) -> R<BTreeSet<TaskId>> {
    Ok(r.vec(|r| Ok(TaskId(r.u64()?)))?.into_iter().collect())
}

fn enc_activity(w: &mut W, a: &Activity) {
    match a {
        Activity::Idle => w.u8(0),
        Activity::Running => w.u8(1),
        Activity::Waiting(reason) => {
            w.u8(2);
            match reason {
                WaitReason::Slot => w.u8(0),
                WaitReason::NotBefore(t) => {
                    w.u8(1);
                    w.u64(t.0);
                }
                WaitReason::Owner => w.u8(2),
                WaitReason::On(s) => {
                    w.u8(3);
                    w.str(s);
                }
            }
        }
        Activity::Held(b) => {
            w.u8(3);
            enc_ids(w, b);
        }
        Activity::Paused => w.u8(4),
    }
}

fn dec_activity(r: &mut Rd) -> R<Activity> {
    Ok(match r.u8()? {
        0 => Activity::Idle,
        1 => Activity::Running,
        2 => Activity::Waiting(match r.u8()? {
            0 => WaitReason::Slot,
            1 => WaitReason::NotBefore(Timestamp(r.u64()?)),
            2 => WaitReason::Owner,
            3 => WaitReason::On(r.str()?),
            _ => return Err(Bad),
        }),
        3 => Activity::Held(dec_ids(r)?),
        4 => Activity::Paused,
        _ => return Err(Bad),
    })
}

fn enc_task(w: &mut W, t: &Task) {
    let Task {
        id,
        project,
        title,
        body,
        priority,
        trust,
        enqueued_at,
        state_entered_at,
        state,
        activity,
        landed,
        explored,
        blockers,
        needed,
        not_before,
        paused,
        failures,
        attempts,
        decision,
        cancel_keeps_branch,
        failure,
        failure_class,
        failure_cause,
        def,
        step,
        step_attempts,
        route,
        explore_returns,
        approved,
        approved_text,
        force_explore,
        refine,
        split_into,
        started_at,
        state_log,
    } = t;
    w.u64(id.0);
    w.u64(project.0);
    w.str(title);
    w.str(body);
    enc_priority(w, priority);
    enc_trust(w, trust);
    w.u64(enqueued_at.0);
    w.u64(state_entered_at.0);
    enc_state(w, state);
    enc_activity(w, activity);
    w.opt(landed, enc_landed);
    w.bool(*explored);
    enc_ids(w, blockers);
    enc_ids(w, needed);
    w.opt(not_before, |w, v| w.u64(v.0));
    w.bool(*paused);
    w.u32(*failures);
    w.seq(attempts.len(), attempts.iter(), |w, (s, n)| {
        enc_state(w, s);
        w.u32(*n);
    });
    w.opt(decision, |w, v| w.u64(v.0));
    w.bool(*cancel_keeps_branch);
    w.opt(failure, |w, v| w.str(v));
    w.opt(failure_class, enc_class);
    w.opt(failure_cause, enc_cause);
    w.str(def);
    w.str(step);
    w.seq(step_attempts.len(), step_attempts.iter(), |w, (s, n)| {
        w.str(s);
        w.u32(*n);
    });
    w.opt(route, enc_route);
    w.u32(*explore_returns);
    w.bool(*approved);
    w.opt(approved_text, |w, (t, b)| {
        w.str(t);
        w.str(b);
    });
    w.bool(*force_explore);
    w.opt(refine, enc_refine);
    w.seq(split_into.len(), split_into.iter(), |w, t| w.u64(t.0));
    w.opt(started_at, |w, v| w.u64(v.0));
    w.seq(state_log.len(), state_log.iter(), |w, m| {
        enc_state(w, &m.state);
        w.u64(m.at.0);
    });
}

fn dec_task(r: &mut Rd) -> R<Task> {
    Ok(Task {
        id: TaskId(r.u64()?),
        project: ProjectId(r.u64()?),
        title: r.str()?,
        body: r.str()?,
        priority: dec_priority(r)?,
        trust: dec_trust(r)?,
        enqueued_at: Timestamp(r.u64()?),
        state_entered_at: Timestamp(r.u64()?),
        state: dec_state(r)?,
        activity: dec_activity(r)?,
        landed: r.opt(dec_landed)?,
        explored: r.bool()?,
        blockers: dec_ids(r)?,
        needed: dec_ids(r)?,
        not_before: r.opt(|r| Ok(Timestamp(r.u64()?)))?,
        paused: r.bool()?,
        failures: r.u32()?,
        attempts: r
            .vec(|r| Ok((dec_state(r)?, r.u32()?)))?
            .into_iter()
            .collect(),
        decision: r.opt(|r| Ok(DecisionId(r.u64()?)))?,
        cancel_keeps_branch: r.bool()?,
        failure: r.opt(|r| r.str())?,
        failure_class: r.opt(dec_class)?,
        failure_cause: r.opt(dec_cause)?,
        def: r.str()?,
        step: r.str()?,
        step_attempts: r.vec(|r| Ok((r.str()?, r.u32()?)))?.into_iter().collect(),
        route: r.opt(dec_route)?,
        explore_returns: r.u32()?,
        approved: r.bool()?,
        approved_text: r.opt(|r| Ok((r.str()?, r.str()?)))?,
        force_explore: r.bool()?,
        refine: r.opt(dec_refine)?,
        split_into: r.vec(|r| Ok(TaskId(r.u64()?)))?,
        started_at: r.opt(|r| Ok(Timestamp(r.u64()?)))?,
        state_log: r.vec(|r| {
            Ok(StateMark {
                state: dec_state(r)?,
                at: Timestamp(r.u64()?),
            })
        })?,
    })
}

fn enc_step_run(w: &mut W, s: &StepRun) {
    let StepRun {
        id,
        task,
        step,
        name,
        attempt,
        started_at,
        outcome,
    } = s;
    w.u64(id.0);
    w.u64(task.0);
    enc_state(w, step);
    w.str(name);
    w.u32(*attempt);
    w.u64(started_at.0);
    w.opt(outcome, enc_outcome);
}

fn dec_step_run(r: &mut Rd) -> R<StepRun> {
    Ok(StepRun {
        id: StepRunId(r.u64()?),
        task: TaskId(r.u64()?),
        step: dec_state(r)?,
        name: r.str()?,
        attempt: r.u32()?,
        started_at: Timestamp(r.u64()?),
        outcome: r.opt(dec_outcome)?,
    })
}

fn enc_build(w: &mut W, b: &BuildRecord) {
    let BuildRecord {
        id,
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
        created_at,
        steps,
        runs,
        artifacts,
        notes,
        notes_edited,
        notes_lines,
        since_build,
        notes_source,
        notes_baseline,
        stale_for,
        outcome,
        errors,
        cancel_reason,
        visibility,
        observed,
        ci_override,
    } = b;
    w.u64(id.0);
    w.u64(project.0);
    w.str(train);
    w.u64(*build);
    w.str(version);
    w.str(tag);
    w.str(base_sha);
    w.str(trigger);
    w.opt(previous_build, |w, v| w.u64(*v));
    w.opt(last_public, |w, v| w.u64(*v));
    w.u32(*landed);
    w.u32(*incoming);
    w.str(log_path);
    w.u64(created_at.0);
    w.seq(steps.len(), steps.iter(), |w, s| {
        let ReleaseStep {
            name,
            state,
            started_at,
            ended_at,
            reason,
        } = s;
        w.str(name);
        enc_rstep(w, state);
        w.u64(started_at.0);
        w.opt(ended_at, |w, v| w.u64(v.0));
        w.str(reason);
    });
    w.seq(runs.len(), runs.iter(), |w, s| {
        let ReleaseProviderRun {
            step,
            provider,
            run_id,
            url,
        } = s;
        w.str(step);
        w.str(provider);
        w.str(run_id);
        w.str(url);
    });
    w.seq(artifacts.len(), artifacts.iter(), |w, s| {
        let ReleaseArtifact {
            name,
            location,
            size,
            sha256,
        } = s;
        w.str(name);
        w.str(location);
        w.u64(*size);
        w.str(sha256);
    });
    w.str(notes);
    w.bool(*notes_edited);
    w.seq(notes_lines.len(), notes_lines.iter(), |w, l| {
        let NoteLine { section, text, ids } = l;
        w.str(section);
        w.str(text);
        w.seq(ids.len(), ids.iter(), |w, i| w.str(i));
    });
    w.seq(since_build.len(), since_build.iter(), |w, i| w.str(i));
    w.str(notes_source);
    w.str(notes_baseline);
    w.opt(stale_for, |w, v| w.u64(*v));
    w.opt(outcome, enc_rout);
    w.seq(errors.len(), errors.iter(), |w, i| w.str(i));
    w.str(cancel_reason);
    enc_vis(w, visibility);
    w.str(observed);
    w.str(ci_override);
}

fn dec_build(r: &mut Rd) -> R<BuildRecord> {
    Ok(BuildRecord {
        id: ReleaseId(r.u64()?),
        project: ProjectId(r.u64()?),
        train: r.str()?,
        build: r.u64()?,
        version: r.str()?,
        tag: r.str()?,
        base_sha: r.str()?,
        trigger: r.str()?,
        previous_build: r.opt(|r| r.u64())?,
        last_public: r.opt(|r| r.u64())?,
        landed: r.u32()?,
        incoming: r.u32()?,
        log_path: r.str()?,
        created_at: Timestamp(r.u64()?),
        steps: r.vec(|r| {
            Ok(ReleaseStep {
                name: r.str()?,
                state: dec_rstep(r)?,
                started_at: Timestamp(r.u64()?),
                ended_at: r.opt(|r| Ok(Timestamp(r.u64()?)))?,
                reason: r.str()?,
            })
        })?,
        runs: r.vec(|r| {
            Ok(ReleaseProviderRun {
                step: r.str()?,
                provider: r.str()?,
                run_id: r.str()?,
                url: r.str()?,
            })
        })?,
        artifacts: r.vec(|r| {
            Ok(ReleaseArtifact {
                name: r.str()?,
                location: r.str()?,
                size: r.u64()?,
                sha256: r.str()?,
            })
        })?,
        notes: r.str()?,
        notes_edited: r.bool()?,
        notes_lines: r.vec(|r| {
            Ok(NoteLine {
                section: r.str()?,
                text: r.str()?,
                ids: r.vec(|r| r.str())?,
            })
        })?,
        since_build: r.vec(|r| r.str())?,
        notes_source: r.str()?,
        notes_baseline: r.str()?,
        stale_for: r.opt(|r| r.u64())?,
        outcome: r.opt(dec_rout)?,
        errors: r.vec(|r| r.str())?,
        cancel_reason: r.str()?,
        visibility: dec_vis(r)?,
        observed: r.str()?,
        ci_override: r.str()?,
    })
}

fn enc_plan(w: &mut W, p: &ReleasePlan) {
    let ReleasePlan {
        id,
        project,
        train,
        version,
        action,
        ci_override,
        members,
        raised,
        card,
        asked,
        paused,
        force,
        phase,
        build,
    } = p;
    w.u64(id.0);
    w.u64(project.0);
    w.str(train);
    w.opt(version, |w, v| w.str(v));
    enc_paction(w, action);
    w.opt(ci_override, |w, v| w.str(v));
    w.seq(members.len(), members.iter(), |w, (t, d)| {
        w.u64(t.0);
        w.bool(*d);
    });
    w.seq(raised.len(), raised.iter(), |w, t| w.u64(t.0));
    w.opt(card, |w, c| {
        let PlanCard {
            kind,
            task,
            question,
        } = c;
        enc_ckind(w, kind);
        w.opt(task, |w, t| w.u64(t.0));
        w.str(question);
    });
    w.bool(*asked);
    w.bool(*paused);
    w.bool(*force);
    match phase {
        PlanPhase::Open => w.u8(0),
        PlanPhase::Starting => w.u8(1),
        PlanPhase::Closed(s) => {
            w.u8(2);
            w.str(s);
        }
    }
    w.opt(build, |w, v| w.u64(*v));
}

fn dec_plan(r: &mut Rd) -> R<ReleasePlan> {
    Ok(ReleasePlan {
        id: PlanId(r.u64()?),
        project: ProjectId(r.u64()?),
        train: r.str()?,
        version: r.opt(|r| r.str())?,
        action: dec_paction(r)?,
        ci_override: r.opt(|r| r.str())?,
        members: r
            .vec(|r| Ok((TaskId(r.u64()?), r.bool()?)))?
            .into_iter()
            .collect(),
        raised: r.vec(|r| Ok(TaskId(r.u64()?)))?,
        card: r.opt(|r| {
            Ok(PlanCard {
                kind: dec_ckind(r)?,
                task: r.opt(|r| Ok(TaskId(r.u64()?)))?,
                question: r.str()?,
            })
        })?,
        asked: r.bool()?,
        paused: r.bool()?,
        force: r.bool()?,
        phase: match r.u8()? {
            0 => PlanPhase::Open,
            1 => PlanPhase::Starting,
            2 => PlanPhase::Closed(r.str()?),
            _ => return Err(Bad),
        },
        build: r.opt(|r| r.u64())?,
    })
}

fn enc_item(w: &mut W, i: &ActionItem) {
    let ActionItem {
        name,
        scope,
        how,
        encode,
        verify,
        blocks,
    } = i;
    w.str(name);
    match scope {
        ActionScope::Repo => w.u8(0),
        ActionScope::Var => w.u8(1),
        ActionScope::Env(e) => {
            w.u8(2);
            w.str(e);
        }
        ActionScope::Manual => w.u8(3),
    }
    w.str(how);
    w.str(encode);
    w.str(verify);
    w.seq(blocks.len(), blocks.iter(), |w, b| match b {
        ActionBlock::Text { text } => {
            w.u8(0);
            w.str(text);
        }
        ActionBlock::Command { run, host, dir } => {
            w.u8(1);
            w.str(run);
            w.str(host);
            w.str(dir);
        }
        ActionBlock::Edit {
            file,
            content,
            action,
        } => {
            w.u8(2);
            w.str(file);
            w.str(content);
            enc_edit(w, action);
        }
        ActionBlock::Content { label, text } => {
            w.u8(3);
            w.str(label);
            w.str(text);
        }
    });
}

fn dec_item(r: &mut Rd) -> R<ActionItem> {
    Ok(ActionItem {
        name: r.str()?,
        scope: match r.u8()? {
            0 => ActionScope::Repo,
            1 => ActionScope::Var,
            2 => ActionScope::Env(r.str()?),
            3 => ActionScope::Manual,
            _ => return Err(Bad),
        },
        how: r.str()?,
        encode: r.str()?,
        verify: r.str()?,
        blocks: r.vec(|r| {
            Ok(match r.u8()? {
                0 => ActionBlock::Text { text: r.str()? },
                1 => ActionBlock::Command {
                    run: r.str()?,
                    host: r.str()?,
                    dir: r.str()?,
                },
                2 => ActionBlock::Edit {
                    file: r.str()?,
                    content: r.str()?,
                    action: dec_edit(r)?,
                },
                3 => ActionBlock::Content {
                    label: r.str()?,
                    text: r.str()?,
                },
                _ => return Err(Bad),
            })
        })?,
    })
}

/// The bytes of a snapshot of `world`: header, payload, checksum of both.
pub fn encode(world: &World) -> Vec<u8> {
    let mut w = W::default();
    w.0.extend_from_slice(MAGIC);
    w.u64(world.now.0);
    let c = world.counters();
    for n in [
        c.next_task,
        c.next_run,
        c.next_decision,
        c.next_release,
        c.next_plan,
    ] {
        w.u64(n);
    }
    w.seq(world.projects.len(), world.projects.values(), |w, p| {
        let Project { id, name } = p;
        w.u64(id.0);
        w.str(name);
    });
    w.seq(world.tasks.len(), world.tasks.values(), enc_task);
    w.seq(
        world.step_runs.len(),
        world.step_runs.values(),
        enc_step_run,
    );
    w.seq(world.decisions.len(), world.decisions.values(), |w, d| {
        let Decision {
            id,
            task,
            question,
            answer,
        } = d;
        w.u64(id.0);
        w.u64(task.0);
        w.str(question);
        w.opt(answer, |w, v| w.str(v));
    });
    w.seq(world.waits.len(), world.waits.values(), |w, x| {
        let Wait {
            task,
            on,
            class,
            since,
        } = x;
        w.u64(task.0);
        w.str(on);
        w.opt(class, |w, v| w.str(v));
        w.u64(since.0);
    });
    let open = world.open_runs();
    w.seq(open.len(), open.iter(), |w, (t, r)| {
        w.u64(t.0);
        w.u64(r.0);
    });
    w.seq(world.releases.len(), world.releases.values(), enc_build);
    w.seq(world.plans.len(), world.plans.values(), enc_plan);
    w.seq(
        world.owner_actions.len(),
        world.owner_actions.iter(),
        |w, (t, items)| {
            w.u64(t.0);
            w.seq(items.len(), items.iter(), enc_item);
        },
    );
    w.seq(
        world.owner_ticks.len(),
        world.owner_ticks.iter(),
        |w, (t, names)| {
            w.u64(t.0);
            w.seq(names.len(), names.iter(), |w, n| w.str(n));
        },
    );
    let sum = checksum(&w.0);
    w.u64(sum);
    w.0
}

/// The world a snapshot holds, or `Bad` if the bytes are not exactly what `encode` writes.
pub fn decode(bytes: &[u8]) -> R<World> {
    if bytes.len() < MAGIC.len() + 8 {
        return Err(Bad);
    }
    let (body, sum) = bytes.split_at(bytes.len() - 8);
    if checksum(body).to_le_bytes() != sum {
        return Err(Bad);
    }
    let mut r = Rd(body);
    if r.take(4)? != MAGIC {
        return Err(Bad);
    }
    let mut w = World::new();
    w.now = Timestamp(r.u64()?);
    let counters = WorldCounters {
        next_task: r.u64()?,
        next_run: r.u64()?,
        next_decision: r.u64()?,
        next_release: r.u64()?,
        next_plan: r.u64()?,
    };
    for p in r.vec(|r| {
        Ok(Project {
            id: ProjectId(r.u64()?),
            name: r.str()?,
        })
    })? {
        w.projects.insert(p.id, p);
    }
    for t in r.vec(dec_task)? {
        w.tasks.insert(t.id, t);
    }
    for s in r.vec(dec_step_run)? {
        w.step_runs.insert(s.id, s);
    }
    for d in r.vec(|r| {
        Ok(Decision {
            id: DecisionId(r.u64()?),
            task: TaskId(r.u64()?),
            question: r.str()?,
            answer: r.opt(|r| r.str())?,
        })
    })? {
        w.decisions.insert(d.id, d);
    }
    for x in r.vec(|r| {
        Ok(Wait {
            task: TaskId(r.u64()?),
            on: r.str()?,
            class: r.opt(|r| r.str())?,
            since: Timestamp(r.u64()?),
        })
    })? {
        w.waits.insert(x.task, x);
    }
    let open: BTreeMap<TaskId, StepRunId> = r
        .vec(|r| Ok((TaskId(r.u64()?), StepRunId(r.u64()?))))?
        .into_iter()
        .collect();
    for b in r.vec(dec_build)? {
        w.releases.insert(b.id, b);
    }
    for p in r.vec(dec_plan)? {
        w.plans.insert(p.id, p);
    }
    for (t, items) in r.vec(|r| Ok((TaskId(r.u64()?), r.vec(dec_item)?)))? {
        w.owner_actions.insert(t, items);
    }
    for (t, names) in r.vec(|r| {
        Ok((
            TaskId(r.u64()?),
            r.vec(|r| r.str())?.into_iter().collect::<BTreeSet<_>>(),
        ))
    })? {
        w.owner_ticks.insert(t, names);
    }
    if !r.0.is_empty() {
        return Err(Bad);
    }
    w.restore(counters, open);
    w.check_invariants().map_err(|_| Bad)?;
    Ok(w)
}

/// Write a snapshot of `world`, taken after event `seq`, and keep only the newest two
/// written by this build. Rows another build wrote are left alone: that build, after a
/// rollback, reads its own and ignores ours.
pub fn write(conn: &Connection, seq: u64, world: &World) -> rusqlite::Result<()> {
    let body = encode(world);
    conn.execute(
        "INSERT OR REPLACE INTO world_snapshots(seq, reducer_hash, body) VALUES (?1, ?2, ?3)",
        params![seq as i64, reducer_hash(), body],
    )?;
    conn.execute(
        "DELETE FROM world_snapshots WHERE reducer_hash = ?1 AND seq NOT IN
           (SELECT seq FROM world_snapshots WHERE reducer_hash = ?1 ORDER BY seq DESC LIMIT 2)",
        params![reducer_hash()],
    )?;
    Ok(())
}

/// The newest snapshot of this build's hash taken at or before `last_seq` that decodes,
/// with its sequence number. Anything else (no table row, another hash, past the log,
/// unreadable) is skipped, never an error.
pub fn load(conn: &Connection, last_seq: u64) -> Option<(u64, World)> {
    let mut st = conn
        .prepare(
            "SELECT seq, body FROM world_snapshots WHERE reducer_hash = ?1 AND seq <= ?2
             ORDER BY seq DESC",
        )
        .ok()?;
    let rows = st
        .query_map(params![reducer_hash(), last_seq as i64], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, Vec<u8>>(1)?))
        })
        .ok()?;
    for row in rows.flatten() {
        if let Ok(w) = decode(&row.1) {
            return Some((row.0 as u64, w));
        }
    }
    None
}

/// The sequence number of the newest snapshot of this build's hash, if any.
pub fn newest_seq(conn: &Connection) -> Option<u64> {
    conn.query_row(
        "SELECT MAX(seq) FROM world_snapshots WHERE reducer_hash = ?1",
        params![reducer_hash()],
        |r| r.get::<_, Option<i64>>(0),
    )
    .optional()
    .ok()
    .flatten()
    .flatten()
    .map(|n| n as u64)
}
