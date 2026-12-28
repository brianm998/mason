// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]

//! #2922: the fallback ladder of recovery. A session that ends without a verdict is tried once at
//! another tier (no budget spent), then the task is retried from develop with the brief and the
//! log tails, and only then handed to the owner; a hand-off is looked at again after its time
//! limit, a failed base-fix task is sent back and then replaced, and a queued session whose task
//! closed stops waiting. Every pass takes the clock as a parameter: nothing sleeps.

use crate::support::*;
use mason_core::*;
use mason_daemon::{fallback, Daemon};
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;

const H: u64 = 3_600_000;

fn world() -> (Scratch, Arc<Daemon>) {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project("scratch", "true", "diagnose = false\n");
    // The background auto-retry pass runs `ttl_pass` and `fix_task_pass` on the real clock; on a
    // loaded machine a test outlives the default 30 s tick, so it is put out of reach.
    let d = s.start_with(|c| c.auto_retry_tick = Duration::from_secs(3600));
    // Nothing runs by itself: the test drives the state.
    mason_daemon::attention::pause(&d, "", "claims", "test", 3600).unwrap();
    (s, d)
}

fn file(d: &Arc<Daemon>, title: &str) -> TaskId {
    let pid = d.project_id_by_name("scratch").unwrap();
    let a = d
        .emit(EventKind::TaskFiled {
            project: pid,
            title: title.into(),
            body: "the body".into(),
            priority: Priority::Normal,
            trust: TrustSource::Owner,
            explored: false,
            proposed: false,
            blockers: vec![],
            not_before: None,
        })
        .unwrap();
    a.effects
        .iter()
        .find_map(|e| match e {
            Effect::TaskCreated { task } => Some(*task),
            _ => None,
        })
        .unwrap()
}

fn fail(d: &Arc<Daemon>, t: TaskId, reason: &str) {
    let _ = d.emit(EventKind::Admitted {
        task: t,
        entry: None,
    });
    d.emit(EventKind::StepFailed {
        task: t,
        reason: reason.into(),
        class: None,
        cause: None,
    })
    .unwrap();
    assert_eq!(state(d, t), State::Failed);
}

fn state(d: &Arc<Daemon>, t: TaskId) -> State {
    d.world().unwrap().tasks[&t].state
}

fn failed_at(d: &Arc<Daemon>, t: TaskId) -> u64 {
    d.world().unwrap().tasks[&t].state_entered_at.0
}

fn retries(d: &Arc<Daemon>, t: TaskId) -> usize {
    d.store
        .read_since(0, 100_000)
        .unwrap()
        .iter()
        .filter(|e| matches!(&e.event.kind, EventKind::Retried { task, .. } if *task == t))
        .count()
}

fn note(d: &Arc<Daemon>, t: TaskId) -> String {
    std::fs::read_to_string(d.task_dir(t).join("retry-note.txt")).unwrap_or_default()
}

fn rows_of(d: &Arc<Daemon>, t: TaskId, cause: &str) -> usize {
    d.store
        .recoveries(Some(t.0))
        .unwrap()
        .iter()
        .filter(|r| r.decision == "fallback" && r.cause == cause)
        .count()
}

#[test]
fn a_crash_is_retried_once_on_another_tier_without_using_budget() {
    let (_s, d) = world();
    let t = file(&d, "crashes");
    fail(&d, t, "the step failed");
    let at = failed_at(&d, t);
    let rows = d.store.recoveries(Some(t.0)).unwrap();
    assert_eq!(
        fallback::next_rung("crash: boom", &rows, at),
        fallback::Rung::Tier
    );
    let budget_before = d.store.diagnoses(Some(t.0)).unwrap().len();
    fallback::note_tier_attempt(&d, t.0, at, "crash: boom");
    // The attempt is a recovery row: no diagnosis row, so the per-task budget is untouched.
    assert_eq!(d.store.diagnoses(Some(t.0)).unwrap().len(), budget_before);
    assert_eq!(rows_of(&d, t, fallback::TIER_CAUSE), 1);
    let rows = d.store.recoveries(Some(t.0)).unwrap();
    assert_eq!(
        fallback::next_rung("crash: boom", &rows, at),
        fallback::Rung::Develop,
        "only once"
    );
}

#[test]
fn two_no_verdict_ends_lead_to_a_retry_from_develop_with_the_batch_log_tail() {
    let (_s, d) = world();
    let t = file(&d, "red batch");
    fail(&d, t, "landing failed: batch #7 was red");
    let at = failed_at(&d, t);
    // The red log of the batch the failure names.
    let batch = d
        .cfg
        .task_dir(0)
        .parent()
        .unwrap()
        .join("batches")
        .join("7");
    std::fs::create_dir_all(&batch).unwrap();
    std::fs::write(batch.join("lint.log"), "lint\nFAILED marker_zq_9\n").unwrap();
    // End one: tried at another tier. End two: the ladder goes on to develop.
    fallback::note_tier_attempt(&d, t.0, at, "crash: boom");
    fallback::after_no_verdict(
        &d,
        t,
        "crash: boom",
        "the recovery session ended without a verdict",
    );
    assert_eq!(retries(&d, t), 1);
    assert_ne!(state(&d, t), State::Failed);
    let n = note(&d, t);
    assert!(
        n.contains("marker_zq_9"),
        "the log tail is in the note: {n}"
    );
    assert!(n.contains("batch #7"), "{n}");
    assert_eq!(rows_of(&d, t, fallback::DEVELOP_CAUSE), 1);
}

#[test]
fn a_handed_off_task_is_picked_up_again_once_the_ttl_has_passed() {
    let (_s, d) = world();
    let t = file(&d, "handed off");
    fail(&d, t, "the step failed");
    let at = failed_at(&d, t);
    let handed = 5_000;
    d.store
        .add_recovery(t.0, "step_failed", "handoff", "stuck", at, handed)
        .unwrap();
    assert_eq!(fallback::handed_off_since(&d, t.0, at), Some(handed));
    // The default limit is two hours: an hour on, nothing happens.
    fallback::ttl_pass(&d, handed + H);
    assert_eq!(retries(&d, t), 0);
    assert_eq!(state(&d, t), State::Failed);
    fallback::ttl_pass(&d, handed + 2 * H);
    assert_eq!(retries(&d, t), 1);
    assert_ne!(state(&d, t), State::Failed);
    assert_eq!(rows_of(&d, t, fallback::TTL_CAUSE), 1);
    assert!(note(&d, t).contains("handed to the owner"));
}

#[test]
fn a_failed_fix_task_is_sent_back_then_replaced_and_the_freeze_follows() {
    let (_s, d) = world();
    let fix = file(&d, "Fix the base: it is red on its own");
    let project = d
        .project(d.world().unwrap().tasks[&fix].project)
        .unwrap()
        .id
        .clone();
    d.store
        .set_freeze(&project, "the base is red: marker_base_red", Some(fix.0), 1)
        .unwrap();
    let rounds = mason_landing::config::DEFAULT_FIX_TASK_ROUNDS as usize;
    for round in 1..=rounds {
        fail(&d, fix, &format!("attempt {round} failed"));
        fallback::fix_task_pass(&d, 10 * round as u64);
        assert_eq!(retries(&d, fix), round, "round {round}");
        assert_ne!(state(&d, fix), State::Failed);
        assert!(note(&d, fix).contains("marker_base_red"));
    }
    // The last round failed too: a fresh fix task replaces it.
    fail(&d, fix, "the last attempt failed");
    fallback::fix_task_pass(&d, 1_000);
    assert_eq!(retries(&d, fix), rounds, "no further round");
    let f = d.store.freezes().unwrap();
    assert_eq!(f.len(), 1);
    let new = f[0].fix_task.expect("the freeze names a fix");
    assert_ne!(new, fix.0);
    let w = d.world().unwrap();
    let body = &w.tasks[&TaskId(new)].body;
    assert!(body.contains("the body"), "{body}");
    assert!(body.contains("the last attempt failed"), "{body}");
    assert!(body.contains("marker_base_red"), "{body}");
    assert_eq!(w.tasks[&TaskId(new)].priority, Priority::Urgent);
    assert_eq!(rows_of(&d, fix, fallback::FIX_REPLACED_CAUSE), 1);
}

#[test]
fn a_queued_diagnosis_whose_task_closed_stops_waiting() {
    let (_s, d) = world();
    let t = file(&d, "closes while queued");
    let alive = fallback::slot_alive(&d, t);
    assert!(alive(), "the task is open");
    d.emit(EventKind::Canceled {
        task: t,
        delete_branch: false,
    })
    .unwrap();
    assert!(!alive(), "the wait ends with the task");
    assert!(!fallback::task_open(&d, t));
}

// ---- a session that cannot reach its API (#3937) --------------------------------------------

fn unreachable_turn() -> serde_json::Value {
    json!([{"replay": format!(
        "{}/../adapters/fixtures/claude/synthetic_api_unreachable.jsonl",
        env!("CARGO_MANIFEST_DIR")
    )}])
}

fn verdict_turn() -> serde_json::Value {
    json!([{"call": {"tool": "submit_diagnosis", "args": {
        "summary": "the step cannot pass as it stands",
        "quote": "the step failed",
        "cause": "code_defect",
        "evidence_lines": ["the step failed"],
        "options": [
            {"label": "Cancel the task", "recommended": true, "action": "cancel"},
            {"label": "Retry from develop", "recommended": false, "action": "retry",
             "note": "try again"}]}}}])
}

/// A failed task and a world whose diagnosis sessions run `turns`, one each.
fn offline(turns: Vec<serde_json::Value>, hold: Duration) -> (Scratch, Arc<Daemon>, TaskId) {
    let s = Scratch::new("true", json!({"steps": {"diagnose": turns}}));
    s.write_project("scratch", "true", "diagnose = false\n");
    let d = s.start_with(|c| {
        c.auto_retry_tick = Duration::from_secs(3600);
        c.network_backoff = vec![Duration::from_millis(10); 2];
        c.network_agent_hold = hold;
    });
    mason_daemon::attention::pause(&d, "", "claims", "test", 3600).unwrap();
    let t = file(&d, "offline");
    fail(&d, t, "the step failed");
    (s, d, t)
}

fn diagnose(d: &Arc<Daemon>, t: TaskId) {
    let run = mason_daemon::http::latest_run(&d.world().unwrap(), t);
    mason_daemon::diagnose::start(d, t, StepRunId(run), true).unwrap();
}

fn noted_outage(d: &Arc<Daemon>, t: TaskId) -> bool {
    d.net.all().iter().any(|(_, task)| *task == t.0)
}

#[test]
fn a_diagnosis_that_cannot_reach_its_api_waits_and_spends_no_retry() {
    let turns = vec![unreachable_turn(), unreachable_turn(), verdict_turn()];
    let (_s, d, t) = offline(turns, Duration::from_secs(60));
    diagnose(&d, t);
    wait_for("a verdict", 120, || {
        !d.store.diagnoses(Some(t.0)).unwrap().is_empty()
    });
    let rows = d.store.diagnoses(Some(t.0)).unwrap();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_ne!(rows[0].verdict, "none", "{rows:?}");
    assert_eq!(rows_of(&d, t, fallback::TIER_CAUSE), 0);
    assert_eq!(rows_of(&d, t, fallback::DEVELOP_CAUSE), 0);
    assert_eq!(retries(&d, t), 0);
    assert!(noted_outage(&d, t));
}

#[test]
fn a_network_that_stays_down_leaves_a_waiting_row_and_no_diagnosis() {
    let turns = (0..10).map(|_| unreachable_turn()).collect();
    let (_s, d, t) = offline(turns, Duration::from_millis(20));
    diagnose(&d, t);
    wait_for("the waiting row", 120, || {
        d.store
            .recoveries(Some(t.0))
            .unwrap()
            .iter()
            .any(|r| r.decision == "waiting" && r.why.starts_with("no session started"))
    });
    assert!(d.store.diagnoses(Some(t.0)).unwrap().is_empty());
    assert_eq!(rows_of(&d, t, fallback::TIER_CAUSE), 0);
    assert_eq!(rows_of(&d, t, fallback::DEVELOP_CAUSE), 0);
    assert_eq!(retries(&d, t), 0);
    assert_eq!(state(&d, t), State::Failed);
    assert!(noted_outage(&d, t));
}
