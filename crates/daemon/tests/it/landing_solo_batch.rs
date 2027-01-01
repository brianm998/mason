// SPDX-License-Identifier: GPL-3.0-or-later

//! s2876 (decision 2629): a lone task fills a batch of `max_size = 1`, so it forms at once and
//! does not wait out `window = "30s"`. The CI-wait modules rely on this. The limit below is a
//! hang limit only; nothing here compares elapsed time.
//!
//! #4319: under `verify = "after"` at most `max_unproven` landings that went alone may lack a
//! verdict; past that a task is tested before it lands.
//!
//! #4990: a task still lands alone when the base moved in `Cargo.lock` and it changed no Cargo
//! file, or in another entry of a list file it changed.

use crate::support;
use mason_core::*;
use mason_daemon::base_verdict::{pass_at, State};
use mason_daemon::landing::{unproven_landings, LANDED_ALONE};
use support::lw::*;
use support::*;

const AFTER: &str = "mode = \"direct\"\nwindow = \"1s\"\nmax_size = 5\nverify = \"after\"\n\
     [[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n\
     [[tier]]\nname = \"lint\"\nsuites = [\"lint\"]\n";

fn notes(w: &W) -> Vec<String> {
    w.d.store
        .batches(Some("scratch"), 50)
        .unwrap()
        .into_iter()
        .map(|b| b.note)
        .collect()
}

fn alone(w: &W) -> usize {
    notes(w)
        .iter()
        .filter(|n| n.starts_with(LANDED_ALONE))
        .count()
}

fn land(w: &W, title: &str, file: &str) -> TaskId {
    let t = w.task(title, &[(file, "1")]);
    wait_for("the task to land", 300, || w.landed(t));
    t
}

/// A world where two landings went alone and have no verdict yet.
fn two_unproven() -> (W, ProjectId) {
    // A post-land run that only ran out of time is no verdict (#4462), so both stay unproven.
    let checks = CHECKS.replacen(
        "echo \"1..1\"\n",
        "echo \"1..1\"\ncase \"$PWD\" in *-postland*) \
         echo \"not ok 1 - s1 (not run: out of time)\"; exit 1;; esac\n",
        1,
    );
    let w = world_built(AFTER, &[("checks.sh", checks.as_str())]);
    let pid = w.d.project_id_by_name("scratch").unwrap();
    // Paths no impact rule names, so their post-land runs have suites to run.
    land(&w, "one", "x/one.txt");
    land(&w, "two", "y/two.txt");
    assert_eq!(alone(&w), 2, "{:?}", notes(&w));
    assert_eq!(unproven_landings(&w.d, pid), 2);
    (w, pid)
}

#[test]
fn a_third_unproven_landing_is_tested_before_it_lands() {
    let (w, _) = two_unproven();
    let c = land(&w, "three", "c/three.txt");
    assert!(w.on_main("c/three.txt"));
    assert_eq!(alone(&w), 2, "{:?}", notes(&w));
    let held = format!("#{} tested before landing: 2 landings", c.0);
    assert!(
        notes(&w).iter().any(|n| n.contains(&held)),
        "{:?}",
        notes(&w)
    );
}

#[test]
fn a_verdict_on_a_later_tip_opens_the_fast_way_again() {
    let (w, pid) = two_unproven();
    let checked = pass_at(&w.d, 1_000_000);
    assert!(
        checked.iter().any(|v| v.state == State::Green),
        "{checked:?}"
    );
    assert_eq!(unproven_landings(&w.d, pid), 0);
    land(&w, "three", "z/three.txt");
    assert_eq!(alone(&w), 3, "{:?}", notes(&w));
    assert_eq!(unproven_landings(&w.d, pid), 1);
}

#[test]
fn a_red_fix_lands_alone_past_the_limit() {
    let (w, _) = two_unproven();
    land(&w, "Fix the base: it is red on its own", "c/fix.txt");
    assert_eq!(alone(&w), 3, "{:?}", notes(&w));
}

#[test]
fn a_lone_task_fills_a_max_size_one_batch_and_lands_inside_the_window() {
    let toml = "mode = \"direct-ci\"\nwindow = \"30s\"\nmax_size = 1\nmax_fold = 4\n[[tier]]\nname = \"batch\"\nsuites = [\"alpha\"]\n";
    let w = world_with(toml, &|s| ci_section(s).0, &[]);
    let t = w.task("solo", &[("x/solo.txt", "1")]);
    wait_for("the lone task to land", 20, || w.landed(t));
    assert!(w.on_main("x/solo.txt"));
}

/// Push to the base and fetch, so that the daemon reads the new tip when it next looks.
fn base_moves(w: &W, file: &str, body: &str) {
    w.s.push_files(&[(file, body)], "the base moves");
    sh(&w.s.repo, &["fetch", "-q", "origin"]);
}

/// A task that changes `file`, tested before the base changed `moved`.
fn land_past(w: &W, file: (&str, &str), moved: (&str, &str)) {
    let t = w.task_with("past a moved base", &[file], |w, _| {
        base_moves(w, moved.0, moved.1);
    });
    wait_for("the task to land", 300, || w.landed(t));
}

#[test]
fn a_moved_cargo_lock_does_not_stop_a_task_that_changed_no_cargo_file() {
    let w = world_built(AFTER, &[]);
    land_past(&w, ("a/one.txt", "1"), ("Cargo.lock", "moved\n"));
    assert_eq!(alone(&w), 1, "{:?}", notes(&w));
}

#[test]
fn a_moved_cargo_lock_stops_a_task_that_changed_a_cargo_toml() {
    let w = world_built(AFTER, &[]);
    land_past(&w, ("a/Cargo.toml", "# mine\n"), ("Cargo.lock", "moved\n"));
    assert_eq!(alone(&w), 0, "{:?}", notes(&w));
}

#[test]
fn a_task_and_the_base_that_added_different_lines_to_a_list_still_land_alone() {
    let toml = format!("{AFTER}[resolve]\ntoken_lines = [\"names.txt\"]\n");
    let base: String = (0..12).map(|i| format!("-p k{i} -- one\n")).collect();
    let w = world_built(&toml, &[("names.txt", base.as_str())]);
    land_past(
        &w,
        ("names.txt", &format!("-p mine -- x\n{base}")),
        ("names.txt", &format!("{base}-p theirs -- y\n")),
    );
    assert_eq!(alone(&w), 1, "{:?}", notes(&w));
}
