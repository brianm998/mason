// SPDX-License-Identifier: GPL-3.0-or-later

//! #812: the landing build floor also runs the tests the batch's skipped tasks add, by name. On
//! 2026-11-21 two fast-tracked tasks landed with their new tests failing, because their code edits
//! had not applied and the floor only proves the merged tree compiles.
//!
//! Real git, real suites, the real coordinator. Nothing here asserts a duration.

use crate::support;
use mason_core::*;
use support::lw::*;
use support::*;

fn fast_track(w: &W, t: TaskId) {
    w.d.store
        .add_debt(
            t.0,
            "scratch",
            mason_daemon::suites::ALL_TESTS,
            "owner skipped",
            "brian",
            false,
            0,
        )
        .unwrap();
}

#[test]
fn a_skipped_task_whose_new_test_fails_is_parked_and_the_others_land() {
    let w = world_new_tests("window = \"20m\"\nmax_size = 2\n");
    let good = w.task_with(
        "good",
        &[("x/good.rs", "#[test]\nfn adds_fine() {}\n")],
        fast_track,
    );
    let bad = w.task_with(
        "bad",
        &[("x/bad.rs", "#[test]\nfn adds_bad() {}\n")],
        fast_track,
    );
    wait_for("the failing one to go back", 180, || {
        w.sent_back(bad).is_some()
    });
    // The red task never filled the second place. Close the window for the green one.
    let pid = w.d.project_id_by_name("scratch").unwrap();
    wait_for("the green task to be ready", 180, || {
        w.landed(good)
            || w.d.landing().in_batch(good)
            || mason_daemon::landing::close_window(&w.d, pid, "brian").is_ok()
    });
    wait_for("the other to land", 180, || w.landed(good));
    assert!(w.on_main("x/good.rs"));
    assert!(!w.on_main("x/bad.rs"));
    assert!(w.sent_back(good).is_none(), "{:?}", w.sent_back(good));
}

#[test]
fn a_skipped_task_whose_new_test_passes_lands() {
    let w = world_new_tests("window = \"20m\"\nmax_size = 1\n");
    let t = w.task_with(
        "fine",
        &[("x/fine.rs", "#[test]\nfn adds_fine() {}\n")],
        fast_track,
    );
    wait_for("it to land", 180, || w.landed(t));
    assert!(w.on_main("x/fine.rs"));
}

fn land_now_running(w: &W, t: TaskId) {
    fast_track(w, t);
    w.d.store
        .set_landing_flag(
            t.0,
            mason_daemon::suites::LAND_NOW_RUNNING,
            "brian",
            0,
            None,
            None,
        )
        .unwrap();
}

/// s943, amended by decision 3472: Land now stops the testing, but the new tests of the tasks
/// are part of the minimum every batch runs, so a task whose new test is red goes back.
#[test]
fn land_now_still_runs_the_new_tests_and_a_red_one_goes_back() {
    let w = world_new_tests("window = \"20m\"\nmax_size = 1\n");
    let t = w.task_with(
        "bad but land now",
        &[("x/bad.rs", "#[test]\nfn adds_bad() {}\n")],
        land_now_running,
    );
    wait_for("it to go back", 180, || w.sent_back(t).is_some());
    assert!(!w.on_main("x/bad.rs"));
    let why = w.sent_back(t).unwrap();
    assert!(why.contains("adds_bad"), "{why}");
}
