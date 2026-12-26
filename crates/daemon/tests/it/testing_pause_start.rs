// SPDX-License-Identifier: GPL-3.0-or-later

//! #2811: the testing pause. The owner starts it for a set of tasks; each gets an open
//! `tests:all` debt that names the pause, a batch of them runs lint and the build floor and no
//! suite, a non-owner is refused, and ending it stops the fast track. No timing is asserted.

use crate::support;
use mason_core::*;
use mason_daemon::{suites, testing_pause};
use support::lw::*;
use support::*;

fn pid(w: &W) -> ProjectId {
    w.d.project_id_by_name("scratch").unwrap()
}

fn owner(w: &W) -> String {
    w.d.cfg.owner_names[0].clone()
}

fn open_debts(w: &W, t: TaskId) -> Vec<mason_store::DebtRow> {
    w.d.store
        .debts(Some(t.0), true)
        .unwrap()
        .into_iter()
        .filter(|x| x.scope == suites::ALL_TESTS)
        .collect()
}

fn start(
    w: &W,
    scope: &str,
    set: &str,
    ids: &[u64],
) -> Result<mason_store::TestingPause, (u16, String)> {
    testing_pause::start(
        &w.d,
        pid(w),
        scope,
        set,
        ids,
        2,
        "queue is long",
        &owner(w),
        mason_daemon::daemon::now_ms(),
    )
}

fn queued_count(w: &W) -> usize {
    w.d.landing().queued(pid(w)).len()
}

fn script(log: &std::path::Path) -> String {
    format!(
        "#!/bin/sh\nn=\"$1\"\necho \"$n\" >> {}\necho \"1..1\"\necho \"ok 1 - $n\"\n",
        log.display()
    )
}

#[test]
fn a_waiting_pause_fast_tracks_the_waiting_tasks_and_ends() {
    let probe = tempfile::tempdir().unwrap();
    let checks = script(&probe.path().join("calls"));
    // A long window and a large batch: the tasks stay queued while the test looks.
    let w = world(
        "window = \"600s\"\nmax_size = 10\n[[tier]]\nname = \"batch\"\nsuites = [\"alpha\"]\n",
        &[("checks.sh", &checks)],
    );
    let t: Vec<TaskId> = (0..3)
        .map(|i| w.task(&format!("t{i}"), &[(&format!("x/{i}.txt"), "1")]))
        .collect();
    wait_for("three queued", 60, || queued_count(&w) == 3);

    // Not the owner: refused, and nothing recorded.
    let now = mason_daemon::daemon::now_ms();
    let refused = testing_pause::start(
        &w.d,
        pid(&w),
        "landing",
        "waiting",
        &[],
        2,
        "x",
        "nobody",
        now,
    );
    assert_eq!(refused.unwrap_err().0, 403);
    assert!(w.d.store.latest_testing_pause(pid(&w).0).unwrap().is_none());

    let p = start(&w, "landing", "waiting", &[]).unwrap();
    assert_eq!(p.tasks.len(), 3);
    for x in &t {
        let debts = open_debts(&w, *x);
        assert_eq!(debts.len(), 1, "task {x:?}");
        assert!(debts[0]
            .reason
            .starts_with(&format!("testing pause #{}", p.id)));
    }
    // A second pause is refused while one is on.
    assert_eq!(start(&w, "landing", "waiting", &[]).unwrap_err().0, 409);

    // A task entering landing later is not in the set of a `waiting` pause.
    let late = w.task("late", &[("x/late.txt", "1")]);
    wait_for("four queued", 60, || queued_count(&w) == 4);
    assert!(open_debts(&w, late).is_empty());

    let status = testing_pause::status_json(&w.d, pid(&w));
    assert_eq!(status["state"], "on");
    assert_eq!(status["set_size"], 3);

    // Only the owner ends it; the tasks that did not land are tested normally again.
    assert!(testing_pause::end(&w.d, pid(&w), Some("nobody"), "owner").is_err());
    assert!(testing_pause::end(&w.d, pid(&w), Some(&owner(&w)), "owner").unwrap());
    assert_eq!(testing_pause::status_json(&w.d, pid(&w))["state"], "ended");
    for x in &t {
        assert!(open_debts(&w, *x).is_empty());
    }
    let after = w.task("after", &[("x/after.txt", "1")]);
    wait_for("five queued", 60, || queued_count(&w) == 5);
    assert!(open_debts(&w, after).is_empty());
}

#[test]
fn an_until_empty_pause_fast_tracks_entering_tasks_and_a_batch_runs_no_suite() {
    let probe = tempfile::tempdir().unwrap();
    let log = probe.path().join("calls");
    let checks = script(&log);
    let w = world(
        "window = \"60s\"\nmax_size = 3\n[[tier]]\nname = \"batch\"\nsuites = [\"alpha\"]\n[[tier]]\nname = \"lint\"\nsuites = [\"lint\"]\n",
        &[("checks.sh", &checks)],
    );
    // A pause that forms batches of three, so the three tasks go at once with no window.
    let p = testing_pause::start_sized(
        &w.d,
        pid(&w),
        "landing",
        "until_empty",
        &[],
        2,
        "queue is long",
        &owner(&w),
        mason_daemon::daemon::now_ms(),
        3,
    )
    .unwrap();
    let t: Vec<TaskId> = (0..3)
        .map(|i| w.task(&format!("t{i}"), &[(&format!("x/{i}.txt"), "1")]))
        .collect();
    wait_for("the tasks to land", 240, || t.iter().all(|x| w.landed(*x)));
    for x in &t {
        let debts = w.d.store.debts(Some(x.0), false).unwrap();
        assert!(
            debts.iter().any(|d| d.scope == suites::ALL_TESTS
                && d.reason.starts_with(&format!("testing pause #{}", p.id))),
            "{debts:?}"
        );
    }
    let calls = std::fs::read_to_string(&log).unwrap_or_default();
    assert!(!calls.lines().any(|l| l == "alpha"), "{calls}");
    // The set is done and nothing waits: the pause ended itself, and the debts stay owed.
    testing_pause::refresh(&w.d, pid(&w));
    let status = testing_pause::status_json(&w.d, pid(&w));
    assert_eq!(status["state"], "ended", "{status}");
    assert_eq!(status["end_reason"], "empty");
    assert_eq!(status["landed"], 3);
    assert_eq!(w.d.store.debts(None, true).unwrap().len(), 3);
}

#[test]
fn scope_landing_keeps_the_test_step_and_scope_all_skips_it() {
    let w = world("window = \"600s\"\nmax_size = 10\n", &[]);
    let queued = |title: &str| {
        w.d.emit(EventKind::TaskFiled {
            project: pid(&w),
            title: title.into(),
            body: String::new(),
            priority: Priority::Normal,
            trust: TrustSource::Owner,
            explored: false,
            proposed: false,
            blockers: vec![],
            not_before: None,
        })
        .unwrap();
        *w.d.world().unwrap().tasks.keys().max().unwrap()
    };
    let a = queued("a");
    let p = start(&w, "landing", "list", &[a.0]).unwrap();
    assert_eq!(open_debts(&w, a).len(), 1);
    // A queued task is not in landing: its own test step still runs its suites.
    assert!(suites::skip_for(&w.d, a, "alpha", "test").is_none());
    assert!(testing_pause::end(&w.d, pid(&w), Some(&owner(&w)), "owner").unwrap());
    assert!(w
        .d
        .store
        .testing_pause(p.id)
        .unwrap()
        .unwrap()
        .ended_at
        .is_some());

    let b = queued("b");
    start(&w, "all", "list", &[b.0]).unwrap();
    assert!(suites::skip_for(&w.d, b, "alpha", "test").is_some());
    // A task of another project, or an unknown one, cannot be listed.
    assert!(testing_pause::end(&w.d, pid(&w), Some(&owner(&w)), "owner").is_ok());
    assert_eq!(start(&w, "all", "list", &[9999]).unwrap_err().0, 400);
    assert_eq!(start(&w, "bogus", "waiting", &[]).unwrap_err().0, 400);
}
