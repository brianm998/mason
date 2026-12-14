// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 2396: in a project with no `[self]` section, a change to `.mason/**` or
//! `.github/workflows/**` waits for the owner; nothing else does, and no weakening scan runs.
//! `protect_minimal = false` turns it off.

use crate::support::lw::*;
use crate::support::*;
use mason_core::*;
use mason_daemon::selfguard;
use std::time::Duration;

const MATRIX: &str = "#[test]\nfn pairs() {\n    assert_eq!(a, 1);\n    assert_eq!(b, 2);\n}\n";

fn plain_world(extra: &'static str) -> W {
    world_with(
        "mode = \"direct\"\nwindow = \"0s\"\n",
        &move |_| extra.to_string(),
        &[
            (".mason/policy.toml", "gate = 1\n"),
            (".github/workflows/ci.yml", "name: ci\n"),
            ("src/lib.rs", "pub fn f() {}\n"),
            ("tests/matrix.rs", MATRIX),
        ],
    )
}

fn owner(w: &W) -> String {
    w.d.cfg.owner_names[0].clone()
}

fn held(w: &W, t: TaskId) -> bool {
    w.d.store.hold(t.0).unwrap().is_some()
}

#[test]
fn a_pipeline_file_change_waits_for_the_owner_and_lands_after_approval() {
    let w = plain_world("");
    let t = w.task("loosen a gate", &[(".mason/policy.toml", "gate = 0\n")]);
    wait_for("the hold", 30, || held(&w, t));
    let hold = w.d.store.hold(t.0).unwrap().unwrap();
    assert!(
        hold.reasons.contains(".mason/policy.toml"),
        "{}",
        hold.reasons
    );
    std::thread::sleep(Duration::from_secs(2));
    assert!(!w.landed(t), "it must not land unapproved");
    assert!(selfguard::approve(&w.d, t, &owner(&w)).unwrap());
    wait_for("it to land", 60, || w.landed(t));
}

#[test]
fn a_workflow_change_waits_too() {
    let w = plain_world("");
    let t = w.task("edit ci", &[(".github/workflows/ci.yml", "name: other\n")]);
    wait_for("the hold", 30, || held(&w, t));
    let hold = w.d.store.hold(t.0).unwrap().unwrap();
    assert!(
        hold.reasons.contains(".github/workflows/ci.yml"),
        "{}",
        hold.reasons
    );
    assert!(!w.landed(t));
}

#[test]
fn an_ordinary_change_and_a_removed_assertion_land_without_a_hold() {
    let w = plain_world("");
    let a = w.task("edit code", &[("src/lib.rs", "pub fn f() { }\n")]);
    wait_for("it to land", 60, || w.landed(a));
    assert!(!held(&w, a));
    let b = w.task(
        "drop an assertion",
        &[(
            "tests/matrix.rs",
            "#[test]\nfn pairs() {\n    assert_eq!(a, 1);\n}\n",
        )],
    );
    wait_for("it to land", 60, || w.landed(b));
    assert!(!held(&w, b), "no weakening scan outside [self]");
}

#[test]
fn the_owner_can_approve_a_minimal_hold_in_advance() {
    let w = plain_world("");
    let t = w.task_with(
        "loosen a gate",
        &[(".mason/policy.toml", "gate = 0\n")],
        |w, t| {
            let by = owner(w);
            let how = selfguard::set_protected_approval(&w.d, t, true, &by).unwrap();
            assert_eq!(how, "in effect: minimal protected set");
        },
    );
    wait_for("it to land", 60, || w.landed(t));
}

#[test]
fn protect_minimal_false_lands_the_same_change_without_a_hold() {
    let w = plain_world("protect_minimal = false\n");
    let t = w.task("loosen a gate", &[(".mason/policy.toml", "gate = 0\n")]);
    wait_for("it to land", 60, || w.landed(t));
    assert!(!held(&w, t));
}
