// SPDX-License-Identifier: GPL-3.0-or-later

//! #2813: the end of a testing pause. It ends when its set is done, by hand or at its expiry;
//! ending starts one full test with trigger `testing-pause`; green pays the pause's debts, red
//! raises one needs_you card naming the tickets. Nothing here waits for time to pass.

use crate::support;
use mason_core::full_test as full;
use mason_core::*;
use mason_daemon::{suites, testing_pause};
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

fn full_rows(w: &W) -> Vec<mason_store::FullTestRow> {
    w.d.store
        .full_tests("scratch", "testing-pause")
        .unwrap_or_default()
}

/// `batch` is the size landing forms at while the pause is on: a test that files that many
/// tasks has its batch form at once, with no window to wait out.
fn start(w: &W, set: &str, ids: &[u64], batch: u64) -> mason_store::TestingPause {
    testing_pause::start_sized(
        &w.d,
        pid(w),
        "landing",
        set,
        ids,
        2,
        "queue is long",
        &owner(w),
        mason_daemon::daemon::now_ms(),
        batch,
    )
    .unwrap()
}

fn one_full_test(w: &W) {
    wait_for("the full test of the pause", 120, || {
        !full_rows(w).is_empty()
    });
    let rows = full_rows(w);
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0].trigger, full::TESTING_PAUSE);
}

#[test]
fn the_last_task_of_the_set_landing_ends_the_pause_and_starts_one_full_test() {
    let w = world(WORLD, &[("checks.sh", CHECKS)]);
    let p = start(&w, "until_empty", &[], 2);
    let t: Vec<TaskId> = (0..2)
        .map(|i| w.task(&format!("t{i}"), &[(&format!("x/{i}.txt"), "1")]))
        .collect();
    wait_for("the tasks to land", 240, || t.iter().all(|x| w.landed(*x)));
    testing_pause::refresh(&w.d, pid(&w));
    let status = testing_pause::status_json(&w.d, pid(&w));
    assert_eq!(status["state"], "ended", "{status}");
    assert_eq!(status["end_reason"], "empty");
    one_full_test(&w);
    // Ending twice starts nothing more.
    testing_pause::refresh(&w.d, pid(&w));
    assert!(!testing_pause::end(&w.d, pid(&w), None, "empty").unwrap());
    assert_eq!(full_rows(&w).len(), 1);
    // A task entering landing now is not fast-tracked.
    let late = w.task("late", &[("x/late.txt", "1")]);
    wait_for("it queued", 60, || w.d.landing().queued(pid(&w)).len() == 1);
    assert!(w
        .d
        .store
        .debts(Some(late.0), true)
        .unwrap()
        .iter()
        .all(|d| !d.reason.starts_with(&format!("testing pause #{}", p.id))));
}

#[test]
fn ending_by_hand_starts_the_full_test() {
    let w = world(WORLD, &[("checks.sh", CHECKS)]);
    let t = w.task("t0", &[("x/0.txt", "1")]);
    start(&w, "list", &[t.0], 1);
    assert!(testing_pause::end(&w.d, pid(&w), Some(&owner(&w)), "owner").unwrap());
    one_full_test(&w);
}

#[test]
fn expiry_ends_the_pause_with_its_own_reason_and_starts_the_full_test() {
    let w = world(WORLD, &[("checks.sh", CHECKS)]);
    // Expired before it began: its window closed at millisecond 2.
    w.d.store
        .start_testing_pause(pid(&w).0, &owner(&w), "r", 1, 2, "landing", "list", &[], 32)
        .unwrap();
    testing_pause::refresh(&w.d, pid(&w));
    let status = testing_pause::status_json(&w.d, pid(&w));
    assert_eq!(status["end_reason"], "expired", "{status}");
    one_full_test(&w);
}

#[test]
fn a_green_full_test_pays_the_debts_of_its_pause() {
    let w = world(WORLD, &[("checks.sh", CHECKS)]);
    let t = w.task("t0", &[("x/0.txt", "1")]);
    let p = start(&w, "waiting", &[], 1);
    wait_for("landed", 240, || w.landed(t));
    assert!(w.d.store.debts(Some(t.0), true).unwrap().len() == 1);
    let row = mason_store::FullTestRow {
        project: "scratch".into(),
        schedule: "testing-pause".into(),
        commit: "abcdef1234567".into(),
        trigger: full::TESTING_PAUSE.into(),
        ..Default::default()
    };
    // A red run leaves them owed; a green one pays them.
    testing_pause::full_finished(&w.d, pid(&w), &row, full::RED);
    assert_eq!(open_all(&w, p.id), 1);
    testing_pause::full_finished(&w.d, pid(&w), &row, full::GREEN);
    assert_eq!(open_all(&w, p.id), 0);
}

#[test]
fn a_full_test_with_only_warnings_pays_the_debts_and_does_not_say_green() {
    let w = world(WORLD, &[("checks.sh", CHECKS)]);
    let t = w.task("t0", &[("x/0.txt", "1")]);
    let p = start(&w, "waiting", &[], 1);
    wait_for("landed", 240, || w.landed(t));
    let row = mason_store::FullTestRow {
        project: "scratch".into(),
        schedule: "testing-pause".into(),
        commit: "abcdef1234567".into(),
        trigger: full::TESTING_PAUSE.into(),
        note: "warning: long tests failed: t_slow, t_slower".into(),
        ..Default::default()
    };
    testing_pause::full_finished(&w.d, pid(&w), &row, full::GREEN);
    assert_eq!(open_all(&w, p.id), 0);
    let said = w.d.store.interventions(0).unwrap();
    let said = &said
        .iter()
        .find(|i| i.kind == "testing_pause_green")
        .expect("announced")
        .detail;
    assert!(
        said.contains("passed with a warning (warning: long tests failed: t_slow, t_slower)"),
        "{said}"
    );
    assert!(!said.contains("is green"), "{said}");
}

fn open_all(w: &W, id: u64) -> usize {
    w.d.store
        .debts(None, true)
        .unwrap()
        .iter()
        .filter(|d| {
            d.scope == suites::ALL_TESTS && d.reason.starts_with(&format!("testing pause #{id}"))
        })
        .count()
}

#[test]
fn a_red_full_test_raises_one_card_that_names_the_tickets() {
    let w = world(WORLD, &[("checks.sh", CHECKS)]);
    let id =
        w.d.store
            .add_full_test(&mason_store::FullTestRow {
                project: "scratch".into(),
                schedule: "testing-pause".into(),
                commit: "abcdef1234567".into(),
                trigger: full::TESTING_PAUSE.into(),
                started_ms: 1,
                ..Default::default()
            })
            .unwrap();
    // While it runs there is a note, not a card for the owner.
    assert!(testing_pause::alerts(&w.d)
        .iter()
        .all(|a| a.1 != "needs_you"));
    w.d.store
        .append_full_test_note(id, "filed #41 (suite alpha red)")
        .unwrap();
    w.d.store.finish_full_test(id, 2, full::RED, "").unwrap();
    let cards: Vec<_> = testing_pause::alerts(&w.d)
        .into_iter()
        .filter(|a| a.1 == "needs_you")
        .collect();
    assert_eq!(cards.len(), 1, "{cards:?}");
    assert!(cards[0].2.contains("#41"), "{cards:?}");
}
