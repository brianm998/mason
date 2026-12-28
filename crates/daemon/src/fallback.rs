// SPDX-License-Identifier: GPL-3.0-or-later

//! The fallback ladder of recovery (task 2922, decision 2842).
//!
//! The owner's rule: an error must never stop the pipeline. A recovery session that ends with no
//! verdict (a crash, a lost host, the deadline, output nobody can parse) used to hand the task to
//! the owner and nothing looked at it again for a day. Now:
//!
//! 1. a `crash`, `host_*` or `deadline` end is tried once more at another tier ([`Rung::Tier`]);
//!    that attempt is a `fallback` recovery row, not a diagnosis row, so it spends no budget;
//! 2. then the task is retried from develop, the brief and the failing log tails as the note
//!    ([`Rung::Develop`]);
//! 3. only then is it handed to the owner ([`Rung::Owner`]).
//!
//! A handed-off task is looked at again once `[health] handoff_ttl_h` has passed
//! ([`ttl_pass`]), and a failed base-fix task is sent back to develop up to `[landing]
//! fix_task_rounds` times before a fresh one, with the evidence, replaces it ([`fix_task_pass`]).
//! Every function that depends on time takes `now`, so a test never sleeps.

use crate::daemon::{now_ms, Daemon};
use mason_core::*;
use mason_store::{DiagnosisRow, RecoveryRow};
use std::sync::Arc;

/// How long a queued session waits for its LLM slot before it gives up (and a "no session
/// started" row lets recovery try again).
pub const SLOT_WAIT_LIMIT_MS: u64 = 30 * 60 * 1000;

/// Retries from develop per task, ever, made by the ladder.
pub const MAX_DEVELOP_RETRIES: usize = 2;

/// How long recovery stays paused after the streak of no-verdict sessions trips.
pub const PAUSE_MS: u64 = 30 * 60 * 1000;

/// The recovery row decision of everything this module writes.
pub const DECISION: &str = "fallback";
/// A session retried at another tier after a crash, host loss or deadline.
pub const TIER_CAUSE: &str = "fallback:tier";
/// A retry from develop made by the ladder.
pub const DEVELOP_CAUSE: &str = "fallback:develop";
/// The ladder run again because a hand-off stood unanswered past its time limit.
pub const TTL_CAUSE: &str = "fallback:ttl";
/// A failed base-fix task sent back to develop (on the fix task's rows).
pub const FIX_ROUND_CAUSE: &str = "fallback:fix-round";
/// A failed base-fix task replaced by a fresh one (on the old fix task's rows).
pub const FIX_REPLACED_CAUSE: &str = "fallback:fix-replaced";

/// The rungs of the ladder, in order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rung {
    /// Run the session once more at another tier.
    Tier,
    /// Retry the task from develop.
    Develop,
    /// Hand it to the owner.
    Owner,
}

/// Whether a session end (as `diagnose::end_name` words it) is one a second try may cure.
pub fn retriable_end(end: &str) -> bool {
    end == "deadline" || end.starts_with("crash") || end.starts_with("host_")
}

fn tried(rows: &[RecoveryRow], failed_at: u64, cause: &str) -> bool {
    rows.iter()
        .any(|r| r.failed_at == failed_at && r.decision == DECISION && r.cause == cause)
}

/// Retries from develop the ladder made for the task so far.
pub fn develop_retries(rows: &[RecoveryRow]) -> usize {
    rows.iter()
        .filter(|r| r.decision == DECISION && r.cause == DEVELOP_CAUSE)
        .count()
}

/// The next rung for a failure whose session ended with `end` and no verdict. `rows` are the
/// task's recovery rows. Pure.
pub fn next_rung(end: &str, rows: &[RecoveryRow], failed_at: u64) -> Rung {
    if retriable_end(end) && !tried(rows, failed_at, TIER_CAUSE) {
        return Rung::Tier;
    }
    if develop_retries(rows) < MAX_DEVELOP_RETRIES {
        return Rung::Develop;
    }
    Rung::Owner
}

/// Whether recovery is paused as a pipeline fault: the last sessions of any tasks all ended
/// without a verdict, and the newest is younger than [`PAUSE_MS`]. The one alert is
/// `diagnose::no_verdict_alert`. Pure.
pub fn paused(rows: &[DiagnosisRow], now: u64) -> bool {
    crate::diagnose::no_verdict_alert(rows).is_some()
        && rows
            .last()
            .is_some_and(|r| now.saturating_sub(r.at_ms) < PAUSE_MS)
}

/// When the task's failure was handed to the owner, if its last word is a hand-off (ladder rows
/// after it do not undo it). Pure.
pub fn handoff_at(rows: &[RecoveryRow], failed_at: u64) -> Option<u64> {
    rows.iter()
        .rev()
        .find(|r| r.failed_at == failed_at && r.decision != DECISION)
        .filter(|r| r.decision == "handoff")
        .map(|r| r.at_ms)
}

/// Whether a hand-off has stood `ttl_ms` with no ladder run since. `ttl_ms` 0 turns it off. Pure.
pub fn ttl_due(rows: &[RecoveryRow], failed_at: u64, now: u64, ttl_ms: u64) -> bool {
    let Some(at) = handoff_at(rows, failed_at) else {
        return false;
    };
    ttl_ms > 0
        && now.saturating_sub(at) >= ttl_ms
        && !rows.iter().any(|r| {
            r.failed_at == failed_at
                && r.decision == DECISION
                && r.cause == TTL_CAUSE
                && r.at_ms >= at
        })
}

/// A slot wait goes on while the task is open and has waited less than `limit`. Pure.
pub fn wait_open(task_open: bool, started: u64, now: u64, limit: u64) -> bool {
    task_open && now.saturating_sub(started) < limit
}

/// Whether the task is still open: not landed, not canceled, and still there.
pub fn task_open(d: &Daemon, task: TaskId) -> bool {
    d.world()
        .ok()
        .and_then(|w| w.tasks.get(&task).map(|t| t.state))
        .is_some_and(|s| !matches!(s, State::Landed | State::Canceled))
}

/// The `alive` check of a queued LLM slot request for `task`: false once the task is closed or
/// the wait has lasted [`SLOT_WAIT_LIMIT_MS`].
pub fn slot_alive(d: &Daemon, task: TaskId) -> impl Fn() -> bool + '_ {
    let started = now_ms();
    move || wait_open(task_open(d, task), started, now_ms(), SLOT_WAIT_LIMIT_MS)
}

/// The note a retry from develop carries: why, the brief and the end of the failing logs. Pure.
pub fn retry_note(why: &str, failure: &str, brief: &str, logs: &str) -> String {
    format!(
        "Recovery could not decide what is wrong with this task ({why}), so it starts again from \
         develop.\n\n# The failure\n{failure}\n\n# The brief\n{brief}\n\n# The end of the failing \
         logs\n{}\n",
        if logs.trim().is_empty() {
            "(no logs)"
        } else {
            logs
        }
    )
}

fn failed_at_of(d: &Daemon, task: TaskId) -> Option<(u64, String, u64)> {
    let w = d.world().ok()?;
    let t = w.tasks.get(&task)?;
    (t.state == State::Failed).then(|| {
        (
            t.state_entered_at.0,
            t.failure.clone().unwrap_or_default(),
            crate::http::latest_run(&w, task),
        )
    })
}

/// When the failure that began at `failed_at` was handed to the owner (for the health check).
pub fn handed_off_since(d: &Daemon, task: u64, failed_at: u64) -> Option<u64> {
    handoff_at(
        &d.store.recoveries(Some(task)).unwrap_or_default(),
        failed_at,
    )
}

/// Record a tier retry of a session that ended with `end`. It is a recovery row, so it is not
/// one of the task's diagnoses and spends none of its budget.
pub fn note_tier_attempt(d: &Daemon, task: u64, failed_at: u64, end: &str) {
    let _ = d.store.add_recovery(
        task,
        TIER_CAUSE,
        DECISION,
        &format!("the session ended with `{end}`: trying once more at another tier"),
        failed_at,
        now_ms(),
    );
}

/// A session could not start for `why`: a waiting row "no session started" lets
/// `recovery::retry_no_session` take over after its cooldown. Only a failed task has one.
pub fn no_session(d: &Daemon, task: TaskId, failed_at: u64, why: &str) {
    if d.world()
        .ok()
        .and_then(|w| w.tasks.get(&task).map(|t| t.state == State::Failed))
        != Some(true)
    {
        return;
    }
    let _ = d.store.add_recovery(
        task.0,
        "step_failed",
        "waiting",
        &format!("no session started: {why}"),
        failed_at,
        now_ms(),
    );
}

/// Retry a failed task from develop with the brief and the log tails as the note. Not more than
/// [`MAX_DEVELOP_RETRIES`] times for a task.
pub fn retry_from_develop(d: &Arc<Daemon>, task: TaskId, why: &str) -> Result<(), String> {
    let (failed_at, failure, latest) =
        failed_at_of(d, task).ok_or_else(|| format!("#{} is not failed", task.0))?;
    let rows = d.store.recoveries(Some(task.0)).unwrap_or_default();
    if develop_retries(&rows) >= MAX_DEVELOP_RETRIES {
        return Err(format!(
            "the {MAX_DEVELOP_RETRIES} retries from develop for this task are used up"
        ));
    }
    let brief = crate::recovery::build_brief(d, task, why, None);
    let logs = crate::diagnose::failure_evidence(&d.cfg, task.0, &failure, 3, 40);
    let ask = crate::http::RetryAsk {
        to: Some("develop".into()),
        seen: Some(latest),
        auto: true,
        message: Some(retry_note(why, &failure, &brief, &logs)),
        ..Default::default()
    };
    crate::http::retry_task(d, task.0, ask).map_err(|e| e.1 .0.to_string())?;
    let _ = d
        .store
        .add_recovery(task.0, DEVELOP_CAUSE, DECISION, why, failed_at, now_ms());
    Ok(())
}

/// A recovery session ended with `end` and no verdict, and its tier retry (if it had one) did
/// too. The ladder goes on: a pause when the streak says the path itself is broken, else a retry
/// from develop, else the owner.
pub fn after_no_verdict(d: &Arc<Daemon>, task: TaskId, end: &str, why: &str) {
    let Some((failed_at, _, _)) = failed_at_of(d, task) else {
        // Not failed (a stuck task's session): there is no develop to go back to.
        crate::recovery::handoff_without_verdict(d, task, why);
        return;
    };
    let all = d.store.diagnoses(None).unwrap_or_default();
    if paused(&all, now_ms()) {
        no_session(
            d,
            task,
            failed_at,
            "recovery is paused: the last sessions all ended without a verdict (a pipeline fault, see the alert)",
        );
        return;
    }
    let rows = d.store.recoveries(Some(task.0)).unwrap_or_default();
    match next_rung(end, &rows, failed_at) {
        Rung::Owner => crate::recovery::handoff_without_verdict(d, task, why),
        Rung::Tier | Rung::Develop => {
            if let Err(e) = retry_from_develop(d, task, why) {
                crate::recovery::handoff(
                    d,
                    task,
                    &format!("{why} (no retry from develop: {e})"),
                    None,
                );
            }
        }
    }
}

/// Run the ladder again for every failed task whose hand-off has stood past
/// `[health] handoff_ttl_h`. `now` is passed in.
pub fn ttl_pass(d: &Arc<Daemon>, now: u64) {
    let ttl = d.cfg.health.limits.handoff_ttl_ms;
    if ttl == 0 {
        return;
    }
    let failed: Vec<(TaskId, u64)> = match d.world() {
        Ok(w) => w
            .tasks
            .values()
            .filter(|t| t.state == State::Failed)
            .map(|t| (t.id, t.state_entered_at.0))
            .collect(),
        Err(_) => return,
    };
    for (task, failed_at) in failed {
        let rows = d.store.recoveries(Some(task.0)).unwrap_or_default();
        if !ttl_due(&rows, failed_at, now, ttl) {
            continue;
        }
        let said = format!(
            "handed to the owner for {} h with no word: the ladder runs again",
            ttl / 3_600_000
        );
        let _ = d
            .store
            .add_recovery(task.0, TTL_CAUSE, DECISION, &said, failed_at, now);
        // The step it has not tried: the tier retry only follows a live session, so what is left
        // is develop, while its retries last.
        if next_rung("", &rows, failed_at) == Rung::Owner {
            continue;
        }
        if let Err(e) = retry_from_develop(d, task, &said) {
            tracing::warn!(
                task = task.0,
                "the ladder could not retry from develop: {e}"
            );
        }
    }
}

fn clip_tail(s: &str, max: usize) -> String {
    let n = s.chars().count();
    if n <= max {
        return s.to_string();
    }
    let skip = n - max;
    format!(
        "(older text cut)\n{}",
        s.chars().skip(skip).collect::<String>()
    )
}

/// The body of a fresh base-fix task: the old one's text, then what this attempt did. Pure.
pub fn fresh_fix_body(
    old_body: &str,
    freeze_reason: &str,
    rounds: u32,
    fix: u64,
    failure: &str,
    logs: &str,
    diff: &str,
) -> String {
    let body = format!(
        "{old_body}\n\n# Attempt that failed: task #{fix}, after {rounds} rounds back in develop\n\
         Why the base is frozen: {freeze_reason}\n\nHow it failed: {failure}\n\n\
         The end of its logs:\n{logs}\n\nIts change against the base:\n{}\n",
        if diff.trim().is_empty() {
            "(no diff)"
        } else {
            diff
        }
    );
    clip_tail(&body, 100_000)
}

/// A failed base-fix task is sent back to develop with the red logs, up to `[landing]
/// fix_task_rounds`; after that a fresh fix task that carries the evidence and the earlier
/// attempts' diffs is filed and the freeze points at it. `now` is passed in.
pub fn fix_task_pass(d: &Arc<Daemon>, now: u64) {
    let freezes = d.store.freezes().unwrap_or_default();
    for f in freezes {
        // A CI freeze has its own watch (ci_watch) that replaces a dead fix.
        if f.source != "post-land" {
            continue;
        }
        let Some(fix) = f.fix_task else { continue };
        let task = TaskId(fix);
        let Some((failed_at, failure, latest)) = failed_at_of(d, task) else {
            continue;
        };
        // A session, a card or an automatic retry already has it.
        if crate::diagnose::running(d, fix).is_some() || crate::diagcause::held(d, fix) {
            continue;
        }
        let (project, old_body) = match d.world() {
            Ok(w) => match w.tasks.get(&task) {
                Some(t) => (t.project, t.body.clone()),
                None => continue,
            },
            Err(_) => continue,
        };
        let Some(p) = d.project(project) else {
            continue;
        };
        let rows = d.store.recoveries(Some(fix)).unwrap_or_default();
        let rounds = rows
            .iter()
            .filter(|r| r.decision == DECISION && r.cause == FIX_ROUND_CAUSE)
            .count() as u32;
        let max = crate::landing::load_config(d, project)
            .map_or(mason_landing::config::DEFAULT_FIX_TASK_ROUNDS, |c| {
                c.fix_task_rounds
            });
        let logs = crate::diagnose::failure_evidence(&d.cfg, fix, &failure, 3, 60);
        if rounds < max {
            let note = format!(
                "The base is frozen red and this is the task that is to fix it (round {} of {max}). \
                 Its last attempt failed, so it starts again from develop.\n\n\
                 # Why the base is frozen\n{}\n\n# How the last attempt failed\n{failure}\n\n\
                 # The end of the red logs\n{logs}\n",
                rounds + 1,
                f.reason
            );
            let ask = crate::http::RetryAsk {
                to: Some("develop".into()),
                seen: Some(latest),
                auto: true,
                message: Some(note),
                ..Default::default()
            };
            match crate::http::retry_task(d, fix, ask) {
                Ok(_) => {
                    let _ = d.store.add_recovery(
                        fix,
                        FIX_ROUND_CAUSE,
                        DECISION,
                        &format!("the base-fix task failed: round {} of {max}", rounds + 1),
                        failed_at,
                        now,
                    );
                }
                Err(e) => tracing::warn!(fix, "the base-fix task could not be retried: {}", e.1 .0),
            }
            continue;
        }
        let diff = mason_landing::git::run(
            &p.path,
            &["diff", &format!("{}...{}", p.base_ref(), p.branch(fix))],
        )
        .unwrap_or_default();
        let diff: String = diff.chars().take(30_000).collect();
        let body = fresh_fix_body(&old_body, &f.reason, rounds, fix, &failure, &logs, &diff);
        let filed = d.emit(EventKind::TaskFiled {
            project,
            title: "Fix the base: it is red on its own".to_string(),
            body,
            priority: Priority::Urgent,
            trust: TrustSource::Owner,
            explored: false,
            proposed: false,
            blockers: vec![],
            not_before: None,
        });
        let new = filed.ok().and_then(|a| {
            a.effects.iter().find_map(|e| match e {
                Effect::TaskCreated { task } => Some(task.0),
                _ => None,
            })
        });
        let Some(new) = new else {
            tracing::warn!(fix, "a fresh base-fix task could not be filed");
            continue;
        };
        if let Err(e) = d.store.set_freeze(&p.id, &f.reason, Some(new), now) {
            tracing::warn!(
                fix,
                new,
                "the freeze could not be pointed at the fresh fix: {e}"
            );
            continue;
        }
        let _ = d.store.add_recovery(
            fix,
            FIX_REPLACED_CAUSE,
            DECISION,
            &format!("replaced by the fresh base-fix task #{new} after {rounds} rounds"),
            failed_at,
            now,
        );
        d.poke();
    }
}

/// What the owner-page needs to know about a freeze's fix task (decision 2857).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FixView {
    pub state: State,
    /// Rounds back in develop the ladder has already made for it.
    pub rounds: u32,
    /// `[landing] fix_task_rounds`; 0 where the freeze has its own watch (CI).
    pub max_rounds: u32,
    /// Recovery handed it to the owner.
    pub handed_off: bool,
}

/// Whether the recovery ladder has run out for a freeze: no fix task exists, or the one that does
/// is not moving (canceled, handed to the owner, waiting on a decision, or failed with every round
/// used). A fix task that is running, queued or about to land is still the ladder's to lift.
pub fn ladder_spent(fix: Option<FixView>) -> bool {
    let Some(f) = fix else { return true };
    match f.state {
        State::Landed => false,
        State::Canceled | State::NeedsAttention => true,
        State::Failed => f.handed_off || f.rounds >= f.max_rounds,
        _ => false,
    }
}

/// What the ladder tried for a fix task, in words, from its recovery rows.
pub fn ladder_tried(rows: &[RecoveryRow]) -> String {
    let count = |cause: &str| rows.iter().filter(|r| r.cause == cause).count();
    let (rounds, replaced) = (count(FIX_ROUND_CAUSE), count(FIX_REPLACED_CAUSE));
    let (tier, develop) = (count(TIER_CAUSE), count(DEVELOP_CAUSE));
    let sessions = rows.iter().filter(|r| r.decision == "session").count();
    let mut parts = vec![];
    if sessions > 0 {
        parts.push(format!("{sessions} diagnosis session(s)"));
    }
    if tier > 0 {
        parts.push(format!("{tier} retry(ies) at another tier"));
    }
    if develop > 0 {
        parts.push(format!("{develop} retry(ies) from develop"));
    }
    if rounds > 0 {
        parts.push(format!("{rounds} fix round(s) back in develop"));
    }
    if replaced > 0 {
        parts.push("a replacement fix task".to_string());
    }
    if rows.iter().any(|r| r.decision == "handoff") {
        parts.push("a hand-off to you".to_string());
    }
    if parts.is_empty() {
        "nothing yet".to_string()
    } else {
        parts.join(", ")
    }
}

/// The ladder's state for one freeze: whether it has run out, the fix task's last failure line,
/// and what was tried.
pub fn freeze_ladder(
    d: &Daemon,
    w: &mason_engine::World,
    f: &mason_store::FreezeRow,
) -> (bool, Option<String>, String) {
    let Some(task) = f.fix_task.and_then(|n| w.tasks.get(&TaskId(n))) else {
        return (true, None, "no fix task exists".to_string());
    };
    let rows = d.store.recoveries(Some(task.id.0)).unwrap_or_default();
    let max = if f.source == "post-land" {
        crate::landing::load_config(d, task.project)
            .map_or(mason_landing::config::DEFAULT_FIX_TASK_ROUNDS, |c| {
                c.fix_task_rounds
            })
    } else {
        0
    };
    let view = FixView {
        state: task.state,
        rounds: rows.iter().filter(|r| r.cause == FIX_ROUND_CAUSE).count() as u32,
        max_rounds: max,
        handed_off: rows.iter().any(|r| r.decision == "handoff"),
    };
    let failure = task
        .failure
        .as_deref()
        .and_then(|t| t.lines().rev().find(|l| !l.trim().is_empty()))
        .map(|l| l.trim().to_string());
    (ladder_spent(Some(view)), failure, ladder_tried(&rows))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_ladder_is_spent_when_no_fix_task_is_moving() {
        let v = |state, rounds, handed_off| {
            Some(FixView {
                state,
                rounds,
                max_rounds: 3,
                handed_off,
            })
        };
        assert!(ladder_spent(None));
        assert!(ladder_spent(v(State::Canceled, 0, false)));
        assert!(ladder_spent(v(State::NeedsAttention, 0, false)));
        assert!(ladder_spent(v(State::Failed, 3, false)));
        assert!(ladder_spent(v(State::Failed, 0, true)));
        assert!(!ladder_spent(v(State::Failed, 1, false)));
        assert!(!ladder_spent(v(State::Developing, 0, false)));
        assert!(!ladder_spent(v(State::Landed, 0, false)));
    }

    fn row(cause: &str, decision: &str, failed_at: u64, at_ms: u64) -> RecoveryRow {
        RecoveryRow {
            id: 0,
            task: 1,
            at_ms,
            cause: cause.into(),
            decision: decision.into(),
            why: String::new(),
            failed_at,
        }
    }

    fn none(id: u64, at_ms: u64) -> DiagnosisRow {
        DiagnosisRow {
            id,
            task: id,
            at_ms,
            verdict: "none".into(),
            args: String::new(),
            status: "none".into(),
            decided_ms: 0,
            card: String::new(),
            failed_at: 1,
        }
    }

    #[test]
    fn only_a_crash_a_host_end_or_the_deadline_is_tried_again() {
        assert!(retriable_end("crash: boom"));
        assert!(retriable_end("host_lost: gone"));
        assert!(retriable_end("host_refusal: no"));
        assert!(retriable_end("deadline"));
        assert!(!retriable_end("no_submission"));
        assert!(!retriable_end("asked"));
    }

    #[test]
    fn a_crash_is_tried_once_at_another_tier_then_goes_to_develop() {
        assert_eq!(next_rung("crash: boom", &[], 5), Rung::Tier);
        let rows = [row(TIER_CAUSE, DECISION, 5, 10)];
        assert_eq!(next_rung("crash: boom", &rows, 5), Rung::Develop);
        // Another failure of the same task starts the ladder again.
        assert_eq!(next_rung("deadline", &rows, 6), Rung::Tier);
        // An end a second try cannot cure goes straight to develop.
        assert_eq!(next_rung("no_submission", &[], 5), Rung::Develop);
    }

    #[test]
    fn the_ladder_ends_at_the_owner_when_develop_retries_are_used_up() {
        let rows: Vec<RecoveryRow> = (0..MAX_DEVELOP_RETRIES)
            .map(|i| row(DEVELOP_CAUSE, DECISION, 1 + i as u64, 1))
            .collect();
        assert_eq!(develop_retries(&rows), MAX_DEVELOP_RETRIES);
        assert_eq!(next_rung("no_submission", &rows, 9), Rung::Owner);
    }

    #[test]
    fn the_streak_pauses_recovery_until_the_pause_is_over() {
        let rows = vec![none(1, 100), none(2, 200), none(3, 300)];
        assert!(paused(&rows, 300 + PAUSE_MS - 1));
        assert!(!paused(&rows, 300 + PAUSE_MS));
        assert!(!paused(&rows[..2], 300));
        assert!(!paused(&[], 300));
    }

    #[test]
    fn a_handoff_is_due_again_after_the_ttl_once() {
        let h = 3_600_000;
        let mut rows = vec![
            row("step_failed", "session", 5, 1_000),
            row("step_failed", "handoff", 5, 2_000),
        ];
        assert_eq!(handoff_at(&rows, 5), Some(2_000));
        assert!(!ttl_due(&rows, 5, 2_000 + 2 * h - 1, 2 * h));
        assert!(ttl_due(&rows, 5, 2_000 + 2 * h, 2 * h));
        assert!(!ttl_due(&rows, 5, 2_000 + 2 * h, 0), "0 turns it off");
        assert!(!ttl_due(&rows, 6, 2_000 + 2 * h, 2 * h), "another failure");
        // The ladder ran: the hand-off still stands, but it is not due again.
        rows.push(row(TTL_CAUSE, DECISION, 5, 2_000 + 2 * h));
        assert_eq!(handoff_at(&rows, 5), Some(2_000));
        assert!(!ttl_due(&rows, 5, 2_000 + 9 * h, 2 * h));
        // Anything that is not a hand-off as the last word is no hand-off.
        rows.push(row("step_failed", "session", 5, 2_000 + 3 * h));
        assert_eq!(handoff_at(&rows, 5), None);
    }

    #[test]
    fn a_slot_wait_ends_when_the_task_closes_or_after_the_limit() {
        assert!(wait_open(
            true,
            0,
            SLOT_WAIT_LIMIT_MS - 1,
            SLOT_WAIT_LIMIT_MS
        ));
        assert!(!wait_open(true, 0, SLOT_WAIT_LIMIT_MS, SLOT_WAIT_LIMIT_MS));
        assert!(!wait_open(false, 0, 1, SLOT_WAIT_LIMIT_MS));
    }

    #[test]
    fn the_retry_note_carries_the_brief_and_the_log_tail() {
        let n = retry_note(
            "why",
            "landing failed: batch #3",
            "the brief",
            "FAILED t::x",
        );
        for part in ["why", "batch #3", "the brief", "FAILED t::x"] {
            assert!(n.contains(part), "{part}: {n}");
        }
        assert!(retry_note("w", "f", "b", "").contains("(no logs)"));
    }

    #[test]
    fn a_fresh_fix_task_keeps_the_old_body_and_the_attempt() {
        let b = fresh_fix_body(
            "old body",
            "red",
            3,
            42,
            "it failed",
            "logs",
            "diff --git a b",
        );
        for part in [
            "old body",
            "#42",
            "3 rounds",
            "it failed",
            "logs",
            "diff --git",
        ] {
            assert!(b.contains(part), "{part}: {b}");
        }
        let long = "x".repeat(200_000);
        assert!(
            fresh_fix_body(&long, "r", 1, 1, "f", "l", "d")
                .chars()
                .count()
                < 100_100
        );
    }
}
