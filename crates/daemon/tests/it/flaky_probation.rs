// SPDX-License-Identifier: GPL-3.0-or-later

//! A fix task for a flaky test that lands leaves its quarantine on probation: it is lifted after
//! `PROBATION_PASSES` later passes, and a flake during probation keeps it and files a task that
//! names the earlier fix. The clock is driven by hand.

use crate::probation_regression::{base_entries, fix_merged, land, quarantine, world};
use crate::support;
use mason_core::*;
use mason_daemon::autoquarantine::*;
use support::*;

const DAY: u64 = 86_400_000;

fn titled(d: &std::sync::Arc<mason_daemon::Daemon>, title: &str) -> Vec<Task> {
    let mut v: Vec<Task> = d
        .world()
        .unwrap()
        .tasks
        .values()
        .filter(|t| t.title == title)
        .cloned()
        .collect();
    v.sort_by_key(|t| t.id.0);
    v
}

fn reason_of(d: &std::sync::Arc<mason_daemon::Daemon>, now: u64) -> Option<String> {
    d.store
        .quarantined(now)
        .unwrap()
        .into_iter()
        .find(|q| q.1 == "t")
        .map(|q| q.4)
}

#[test]
fn a_landed_fix_puts_the_quarantine_on_probation_n_passes_lift_it_and_a_flake_keeps_it() {
    let s = Scratch::new("true", happy_script());
    let d = s.start();
    let pid = d.project_id_by_name("scratch").unwrap();
    let now = 1_000 * DAY;
    d.store.note_passing("unit", &["t".into()], now).unwrap();
    for (task, ago) in [(1, 3), (2, 2), (3, 1)] {
        d.store
            .record_flaky("unit", "t", task, now - ago * DAY, false)
            .unwrap();
    }
    consider_at(&d, pid, "unit", &["t".into()], now, &[vec![]]);
    let fix = titled(&d, "flaky: unit t");
    assert_eq!(fix.len(), 1);
    let fix_id = fix[0].id.0;
    assert!(!fix[0].body.contains("did not hold"));

    // Its task lands: probation, not a lift.
    start_probation(&d, now, |t| t == fix_id);
    let r = reason_of(&d, now).expect("still quarantined");
    assert_eq!(probation_of(&r), Some(0), "{r}");

    // A flake during probation keeps it and files a task naming the earlier fix.
    d.store
        .record_flaky("unit", "t", 9, now + 1, false)
        .unwrap();
    // The first task is still open in this world, so it is the one reused; close the case by
    // asking with a fix that landed at `now`, as the daemon would.
    consider_at(
        &d,
        pid,
        "unit",
        &["t".into()],
        now + 2,
        &[vec![(fix_id, now)]],
    );
    let r = reason_of(&d, now + 2).expect("still quarantined");
    assert_eq!(probation_of(&r), None, "the fix did not hold: {r}");

    // Passing runs: put it back on probation and count to the limit.
    start_probation(&d, now + 3, |_| true);
    for i in 0..PROBATION_PASSES {
        assert!(reason_of(&d, now + 3).is_some(), "pass {i}");
        count_passes(&d, "unit", &["t".into()], now + 3);
    }
    assert!(reason_of(&d, now + 3).is_none(), "lifted after N passes");
}

#[test]
fn a_canceled_fix_puts_the_quarantine_on_probation_and_flakes_before_the_cancel_do_not_end_it() {
    let s = Scratch::new("true", happy_script());
    let d = s.start();
    let pid = d.project_id_by_name("scratch").unwrap();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    d.store.note_passing("unit", &["t".into()], now).unwrap();
    for (task, ago) in [(1, 3), (2, 2), (3, 1)] {
        d.store
            .record_flaky("unit", "t", task, now - ago * DAY, false)
            .unwrap();
    }
    consider_at(&d, pid, "unit", &["t".into()], now, &[vec![]]);
    let fix = titled(&d, "flaky: unit t");
    assert_eq!(fix.len(), 1);
    d.emit(EventKind::Canceled {
        task: fix[0].id,
        delete_branch: false,
    })
    .unwrap();
    let canceled = d.world().unwrap().tasks[&fix[0].id].state_entered_at.0;

    lift_landed(&d);
    let r = reason_of(&d, canceled).expect("still quarantined, not lifted by the cancel");
    assert_eq!(probation_of(&r), Some(0), "{r}");
    // The three flakes from before the cancel say nothing about it.
    consider_at(&d, pid, "unit", &["t".into()], canceled + 1, &[vec![]]);
    let r = reason_of(&d, canceled + 1).unwrap();
    assert_eq!(probation_of(&r), Some(0), "{r}");
    assert_eq!(titled(&d, "flaky: unit t").len(), 1);

    // One after it does: off probation, with a new task.
    d.store
        .record_flaky("unit", "t", 9, canceled + 2, false)
        .unwrap();
    consider_at(&d, pid, "unit", &["t".into()], canceled + 3, &[vec![]]);
    let r = reason_of(&d, canceled + 3).unwrap();
    assert_eq!(probation_of(&r), None, "flaked on probation: {r}");
    let tasks = titled(&d, "flaky: unit t");
    assert_eq!(tasks.len(), 2);
    assert_eq!(task_in(&r), Some(tasks[1].id.0), "{r}");
}

#[test]
fn a_quarantined_test_that_fails_alone_at_two_bases_is_red() {
    // Through landing: the test is broken on the base and its quarantine is not on probation.
    let dir = tempfile::tempdir().unwrap();
    let w = world(dir.path().join("once").to_str().unwrap());
    let first = fix_merged(&w, "broken");
    quarantine(&w, "auto: flaky in 3 tasks since 2026-12-01");
    land(&w, "one", "x/one.txt");
    assert!(base_entries(&w).is_empty(), "one base is not enough");
    land(&w, "two", "x/two.txt");
    let rows = base_entries(&w);
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(
        (rows[0].suite.as_str(), rows[0].first_base.as_str()),
        ("integration~ledger", first.as_str())
    );
    let tasks = titled(&w.d, "flaky: integration known_red");
    assert_eq!(tasks.len(), 1);
    assert_eq!(tasks[0].priority, Priority::Urgent);
    assert_eq!(rows[0].fix_task, Some(tasks[0].id.0));

    // A pass between two failures starts the count again, and one base is checked once.
    let pid = w.d.project_id_by_name("scratch").unwrap();
    let now = mason_daemon::daemon::now_ms();
    for (test, owner) in [("t", "mason"), ("mine", "brian")] {
        w.d.store
            .put_flaky_quarantine("integration", test, owner, now + DAY, "why", "", now)
            .unwrap();
    }
    assert!(!claim_base_check(
        &w.d.store,
        "integration",
        "mine",
        "a",
        now
    ));
    for (base, error) in [("a", Some("boom")), ("b", None), ("c", Some("boom"))] {
        assert!(claim_base_check(&w.d.store, "integration", "t", base, now));
        assert!(!claim_base_check(&w.d.store, "integration", "t", base, now));
        base_checked(&w.d, pid, "integration", "t", base, error);
    }
    assert_eq!(base_entries(&w).len(), 1, "{:?}", base_entries(&w));
    assert!(claim_base_check(&w.d.store, "integration", "t", "d", now));
    base_checked(&w.d, pid, "integration", "t", "d", Some("boom"));
    let rows = base_entries(&w);
    let t = rows.iter().find(|r| r.test == "t").expect("red now");
    assert_eq!(t.first_base, "c");
    assert_eq!(titled(&w.d, "flaky: integration t").len(), 1);
}
