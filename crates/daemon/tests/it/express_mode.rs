// SPDX-License-Identifier: GPL-3.0-or-later

//! #2954: `mason express`, the queue-wide fast track: a testing pause of scope `landing`, set
//! `until_empty`. Tasks that reach landing while it lasts get the fast-track debt with no
//! further command; ending it stops that; it ends by itself when landing is empty and starts
//! the one full test. No timing is asserted.

use crate::support;
use mason_core::full_test as full;
use mason_core::*;
use mason_daemon::testing_pause;
use support::lw::*;
use support::*;

const WORLD: &str = "window = \"60s\"\nmax_size = 3\n[[tier]]\nname = \"batch\"\nsuites = [\"alpha\"]\n[[tier]]\nname = \"lint\"\nsuites = [\"lint\"]\n";
const CHECKS: &str = "#!/bin/sh\necho \"1..1\"\necho \"ok 1 - $1\"\n";

fn pid(w: &W) -> ProjectId {
    w.d.project_id_by_name("scratch").unwrap()
}

fn owner(w: &W) -> String {
    w.d.cfg.owner_names[0].clone()
}

fn on(w: &W) -> mason_store::TestingPause {
    testing_pause::express_on(
        &w.d,
        pid(w),
        2,
        "queue is long",
        &owner(w),
        mason_daemon::daemon::now_ms(),
    )
    .unwrap()
}

fn fast_track_debts(w: &W, t: TaskId, pause: u64) -> usize {
    w.d.store
        .debts(Some(t.0), true)
        .unwrap()
        .iter()
        .filter(|d| d.reason.starts_with(&format!("testing pause #{pause}")))
        .count()
}

#[test]
fn a_task_reaching_landing_while_express_is_on_is_fast_tracked_until_it_is_off() {
    let w = world(WORLD, &[("checks.sh", CHECKS)]);
    let p = on(&w);
    assert_eq!(p.scope, "landing");
    assert_eq!(p.set_kind, "until_empty");
    let t = w.task("t0", &[("x/0.txt", "1")]);
    wait_for("the task to be fast-tracked", 240, || {
        fast_track_debts(&w, t, p.id) == 1 || w.landed(t)
    });
    assert_eq!(fast_track_debts(&w, t, p.id), 1);
    // Off: a task arriving afterwards is not.
    assert!(testing_pause::end(&w.d, pid(&w), Some(&owner(&w)), "owner").unwrap());
    let late = w.task("late", &[("x/late.txt", "1")]);
    wait_for("it queued", 240, || {
        w.d.landing().queued(pid(&w)).len() == 1 || w.landed(late)
    });
    assert_eq!(fast_track_debts(&w, late, p.id), 0);
}

#[test]
fn express_ends_by_itself_when_landing_is_empty_and_runs_the_one_full_test() {
    let w = world(WORLD, &[("checks.sh", CHECKS)]);
    let p = on(&w);
    let t = w.task("t0", &[("x/0.txt", "1")]);
    // Close the window instead of waiting it out: express's batch is never full with one task.
    wait_for("it to land", 240, || {
        let _ = mason_daemon::landing::close_window(&w.d, pid(&w), &owner(&w));
        w.landed(t)
    });
    testing_pause::refresh(&w.d, pid(&w));
    let status = testing_pause::status_json(&w.d, pid(&w));
    assert_eq!(status["state"], "ended", "{status}");
    assert_eq!(status["end_reason"], "empty");
    assert_eq!(status["id"], p.id);
    wait_for("the full test of the pause", 120, || {
        !w.d.store
            .full_tests("scratch", "testing-pause")
            .unwrap_or_default()
            .is_empty()
    });
    let rows = w.d.store.full_tests("scratch", "testing-pause").unwrap();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0].trigger, full::TESTING_PAUSE);
}

#[test]
fn express_status_reports_the_set_the_start_and_the_count() {
    let w = world(WORLD, &[("checks.sh", CHECKS)]);
    let p = on(&w);
    let status = testing_pause::status_json(&w.d, pid(&w));
    assert_eq!(status["state"], "on", "{status}");
    assert_eq!(status["set"], "until_empty");
    assert_eq!(status["scope"], "landing");
    assert_eq!(status["started_at"], p.started_at);
    assert_eq!(status["set_size"], 0);
    let line = status["line"].as_str().unwrap();
    assert!(line.starts_with("express on since "), "{line}");
    assert!(line.contains("0 tasks fast-tracked"), "{line}");
    assert!(
        line.contains("ends when the queue is empty or at "),
        "{line}"
    );
    assert_eq!(
        testing_pause::express_text(&w.d, pid(&w)).as_deref(),
        Some(line)
    );
}
