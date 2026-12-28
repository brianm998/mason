// SPDX-License-Identifier: GPL-3.0-or-later

//! Drive the sweep clock past both limits while a test job holds its run open.

use crate::support::*;
use mason_core::{State, StepRunId, TaskId};
use mason_daemon::http::{retry_task_at, RetryAsk};
use mason_daemon::never_polled::{silent_pass, IDLE_NOTE, SILENT_REASON};
use mason_daemon::Daemon;
use std::sync::Arc;

fn testing() -> (
    Scratch,
    Arc<Daemon>,
    TaskId,
    StepRunId,
    u64,
    tempfile::TempDir,
) {
    let gate = tempfile::tempdir().unwrap();
    let ready = gate.path().join("ready");
    let cmd = format!(
        "touch '{}'; while [ ! -f '{}' ]; do sleep 0.05; done",
        ready.display(),
        gate.path().join("go").display()
    );
    let s = Scratch::new(&cmd, happy_script());
    let d = s.start();
    let t = file_task(&d, "silent test");
    wait_for("test job", 60, || {
        ready.exists() && state_of(&d, t) == State::Testing
    });
    let run = d.world().unwrap().open_run(t).unwrap();
    let limits = &d.cfg.health.limits;
    let now =
        mason_daemon::daemon::now_ms() + limits.stuck_min_ms.max(limits.host_silent_ms) + 60_000;
    (s, d, t, run, now, gate)
}

#[test]
fn a_silent_test_step_whose_only_progress_is_the_idle_note_is_restarted() {
    let (_s, d, t, run, now, _gate) = testing();
    let note = format!("{IDLE_NOTE}cargo; step open 343 min");
    d.progress_report(run, |p, _| p.set_message(&note, now));
    assert_eq!(d.progress_of_task(t).len(), 1);
    assert_eq!(d.progress_of(run.0).unwrap().message, note);
    assert_eq!(silent_pass(&d, &d.world().unwrap(), now), vec![t.0]);
    assert_eq!(
        d.store.auto_retry_reasons_since(t.0, 0).unwrap(),
        vec![SILENT_REASON]
    );
}

#[test]
fn a_real_progress_change_still_counts_as_life() {
    let (_s, d, t, run, now, _gate) = testing();
    d.progress_report(run, |p, _| p.report_done("tests", 17, now));
    assert!(silent_pass(&d, &d.world().unwrap(), now).is_empty());
    assert_eq!(d.world().unwrap().open_run(t), Some(run));
    assert!(d.store.auto_retry_reasons_since(t.0, 0).unwrap().is_empty());
}

#[test]
fn a_refused_silent_restart_is_recorded_with_its_reason() {
    let (_s, d, t, run, now, _gate) = testing();
    // Another retry wins between the sweep's snapshot and the guarded restart.
    let snapshot = d.world().unwrap();
    let ask = RetryAsk {
        to: Some("test".into()),
        restart: true,
        auto: true,
        ..Default::default()
    };
    retry_task_at(&d, t.0, ask, now).unwrap();
    wait_for("replacement test run", 60, || {
        d.world().unwrap().open_run(t).is_some_and(|id| id != run)
    });
    let latest = d.world().unwrap().open_run(t).unwrap();
    assert!(silent_pass(&d, &snapshot, now).is_empty());
    let rows = d.store.interventions(0).unwrap();
    let refusal = rows
        .iter()
        .find(|i| i.task == Some(t.0) && i.kind == "silent_restart_refused")
        .unwrap();
    assert_eq!(
        refusal.reason,
        format!("already retried (run {} is running)", latest.0)
    );
    assert!(d.store.auto_retry_reasons_since(t.0, 0).unwrap().is_empty());
}
