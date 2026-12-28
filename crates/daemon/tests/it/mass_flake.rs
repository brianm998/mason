// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 3433: a shard that dies and passes on rerun is one `shard_flake` event, never a flaky
//! row per test, and never an input of auto-quarantine.

use crate::support::*;
use mason_daemon::autoquarantine::consider;
use mason_daemon::daemon::now_ms;
use mason_daemon::massflake::{self, MASS_FLAKE};

fn names(binary: &str, n: usize) -> Vec<String> {
    (0..n).map(|i| format!("{binary}::m::t{i}")).collect()
}

/// What the suite runner does with the flaky tests of one rerun.
fn run(d: &std::sync::Arc<mason_daemon::Daemon>, task: u64, tests: Vec<String>) {
    let (singles, shards) = massflake::split(tests);
    massflake::record(d, "unit", &shards);
    for t in &singles {
        d.store
            .record_flaky_in("unit", t, task, Some("scratch"), now_ms(), false)
            .unwrap();
    }
    let pid = d.project_id_by_name("scratch").unwrap();
    consider(d, pid, "unit", &singles);
}

#[test]
fn a_rerun_that_turns_a_whole_shard_green_records_one_shard_flake_and_no_test_flakes() {
    let s = Scratch::new("true", happy_script());
    let d = s.start();
    run(&d, 1, names("landing_floor", 10));
    run(&d, 2, names("big", MASS_FLAKE + 1));
    assert!(d.store.flaky_since(0).unwrap().is_empty());
    let rows = d.store.health_since(&[massflake::KIND], 0).unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].key, "landing_floor");
    assert!(rows[0].detail.contains("\"count\":10"));
}

#[test]
fn a_mass_flake_never_counts_toward_auto_quarantine() {
    let s = Scratch::new("true", happy_script());
    let d = s.start();
    let tests = names("landing_floor", 10);
    d.store.note_passing("unit", &tests, now_ms()).unwrap();
    for task in 1..=3 {
        run(&d, task, tests.clone());
    }
    assert!(d.store.flaky_since(0).unwrap().is_empty());
    assert!(d.store.quarantined(now_ms()).unwrap().is_empty());
}

#[test]
fn two_tests_that_flake_alone_are_still_recorded_one_by_one() {
    let s = Scratch::new("true", happy_script());
    let d = s.start();
    let tests = vec!["a::x".to_string(), "b::y".to_string()];
    run(&d, 1, tests);
    assert_eq!(d.store.flaky_since(0).unwrap().len(), 2);
    assert!(d
        .store
        .health_since(&[massflake::KIND], 0)
        .unwrap()
        .is_empty());
}

#[test]
fn the_cleanup_removes_rows_of_a_step_run_that_recorded_more_than_the_limit() {
    let s = Scratch::new("true", happy_script());
    let d = s.start();
    let now = now_ms();
    for t in names("big", MASS_FLAKE + 1) {
        d.store.record_flaky("unit", &t, 1, now, false).unwrap();
    }
    d.store.record_flaky("unit", "a::x", 2, now, false).unwrap();
    d.store.record_flaky("unit", "b::y", 2, now, false).unwrap();
    assert_eq!(massflake::cleanup(&d, MASS_FLAKE), MASS_FLAKE + 1);
    assert_eq!(d.store.flaky_since(0).unwrap().len(), 2);
}
