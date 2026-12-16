// SPDX-License-Identifier: GPL-3.0-or-later

//! The landing worlds of the CI-mode, red-ladder, lint and diagnosis tests keep a long window
//! (`landing_window_always`), so a batch that is not full waits it out. These tests are about
//! something else, so each world's `max_size` must be the number of tasks the test files (or a
//! divisor of it, for a test that files its tasks in full batches one after the other). A
//! later edit that adds a task to a solo world fails here, at the string, instead of by
//! waiting 30 s. Pure: it reads strings and source text, nothing runs.

use crate::{landing, landing_cheap_ladder, landing_modes, support};

fn max_size(toml: &str) -> usize {
    toml.lines()
        .find_map(|l| l.strip_prefix("max_size = "))
        .unwrap_or_else(|| panic!("no max_size in {toml:?}"))
        .trim()
        .parse()
        .unwrap()
}

/// The number of `.task(` filings in the body of `fn name` in `src`.
fn tasks_filed(src: &str, name: &str) -> usize {
    let at = src
        .find(&format!("fn {name}("))
        .unwrap_or_else(|| panic!("no fn {name}"));
    let rest = &src[at..];
    let end = rest.find("\n}\n").unwrap_or(rest.len());
    rest[..end].matches(".task(").count()
}

fn check(src: &str, name: &str, toml: &str) {
    let (n, size) = (tasks_filed(src, name), max_size(toml));
    assert!(n > 0 && size > 0, "{name}: {n} tasks, max_size {size}");
    assert_eq!(
        n % size,
        0,
        "{name} files {n} tasks into a world of max_size {size}: a short batch waits out the window"
    );
}

#[test]
fn the_ci_mode_worlds_size_their_batch_to_the_tasks_the_test_files() {
    let src = include_str!("landing_modes.rs");
    let solo = landing_modes::toml_solo("direct-ci", "");
    assert_eq!(max_size(&solo), 1);
    check(
        src,
        "direct_ci_folds_in_a_moved_base_and_runs_ci_again",
        &solo,
    );
    check(
        src,
        "local_only_ci_leaves_the_base_to_the_owner_and_only_the_candidate_leaves",
        &solo,
    );
    check(
        src,
        "plain_local_only_lands_on_the_local_base_and_leaves_the_push_to_the_owner",
        &landing_modes::toml_sized("local-only", 2, ""),
    );
}

#[test]
fn the_red_ladder_and_lint_worlds_size_their_batch_to_the_tasks_the_test_files() {
    let src = include_str!("landing.rs");
    let one = "window = \"1s\"\nmax_size = 1\n";
    check(src, "a_flaky_red_passes_on_the_rerun", one);
    check(
        src,
        "a_base_move_that_would_turn_the_suite_red_lands_the_batch_and_owes_the_suite",
        one,
    );
    for name in [
        "a_batch_that_is_not_lint_clean_is_parked_with_the_lint_in_its_note",
        "a_lint_clean_batch_lands",
        "a_batch_whose_testing_was_skipped_still_runs_the_lint_check",
    ] {
        check(src, name, landing::LINT_SOLO);
    }
    for (name, n) in [
        (
            "lint_runs_before_the_batch_suite_and_parks_only_the_task_that_touches_the_file",
            2,
        ),
        (
            "a_coloured_clippy_red_parks_the_task_that_touches_the_file_without_a_split",
            3,
        ),
        (
            "a_guard_line_naming_a_file_one_task_added_parks_that_task_without_a_split",
            3,
        ),
        (
            "a_lint_red_in_a_file_no_task_touches_is_not_blamed_by_file",
            1,
        ),
    ] {
        check(src, name, &landing::lint_and_batch(n));
    }
    for name in [
        "the_retest_after_a_moved_base_holds_a_compile_lease_and_not_the_repository_lock",
        "the_retest_builds_holding_compile_then_tests_without_it",
        "a_batch_whose_testing_was_skipped_is_rebuilt_but_not_retested_when_the_base_moves",
    ] {
        check(src, name, support::lw::SOLO_WINDOW);
    }
}

#[test]
fn the_ladder_and_diagnosis_ci_worlds_size_their_batch_to_the_tasks_the_test_files() {
    check(
        include_str!("landing_cheap_ladder.rs"),
        "a_ci_that_never_answers_blames_nobody_and_splits_nothing",
        &landing_cheap_ladder::ci_toml(2),
    );
}

// `diagnose_cause` is a Unix-only module (`#![cfg(unix)]`), so its world is checked on Unix only:
// on Windows the import does not resolve and `windows-check` cannot build the test target.
#[cfg(unix)]
#[test]
fn the_diagnosis_ci_world_sizes_its_batch_to_the_tasks_the_test_files() {
    check(
        include_str!("diagnose_cause.rs"),
        "a_ci_stuck_alert_starts_a_batch_diagnosis_while_the_batch_is_still_waiting",
        crate::diagnose_cause::STUCK_TOML,
    );
}
