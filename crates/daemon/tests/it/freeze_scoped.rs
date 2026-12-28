// SPDX-License-Identifier: GPL-3.0-or-later

//! #3137: a base-red freeze holds only the tasks whose impact pick covers a suite with red
//! tests; a task that reaches none of them lands during the freeze.

use crate::support;
use support::lw::*;
use support::wait_for;

const DEFINITION: &str = r#"schema = 1
start = "develop"

[step.develop]
type = "agent"
category = "developing"
next = "land"

[step.land]
type = "landing"
category = "landing"
on_red = "develop"
max_rounds = 3

[impact]
"a/**" = ["first"]
"x/**" = ["second"]

[suite.first]
command = "sh checks.sh first"
parser = "tap"
min_tests = 1
level = "unit"

[suite.second]
command = "sh checks.sh second"
parser = "tap"
min_tests = 1
level = "unit"
"#;

const CHECKS: &str = "#!/bin/sh\necho 1..1\necho \"ok 1 - $1\"\n";

const TIER: &str =
    "window = \"1s\"\nmax_size = 1\n[[tier]]\nname = \"batch\"\nsuites = [\"first\", \"second\"]\n";

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

/// A world whose base is red on one test of suite `first`, with a base-red freeze held for a
/// fix task that is not one of the tasks filed here.
fn frozen_world() -> W {
    let w = world(
        TIER,
        &[(".mason/mason.toml", DEFINITION), ("checks.sh", CHECKS)],
    );
    let now = now_ms();
    w.d.store
        .put_partial_baseline(
            "tip",
            "first",
            &["red_test".into()],
            &["red_test".into()],
            now,
        )
        .unwrap();
    w.d.store
        .set_base_red_freeze("scratch", "red_test fails on the base", Some(999_999), now)
        .unwrap();
    w
}

#[test]
fn a_task_not_reaching_the_red_tests_lands_during_a_freeze() {
    let w = frozen_world();
    let t = w.task("clear of the red", &[("x/c.txt", "1")]);
    wait_for("the clear task to land under the freeze", 240, || {
        w.landed(t)
    });
    assert_eq!(w.d.store.freezes().unwrap().len(), 1, "the freeze stays");
}

#[test]
fn a_task_reaching_the_red_tests_waits_for_the_fix() {
    let w = frozen_world();
    let held = w.task("reaches the red", &[("a/c.txt", "1")]);
    // A task clear of the red lands behind it: when that has landed, the held one has had
    // its turns in the queue.
    let clear = w.task("clear of the red", &[("x/c.txt", "1")]);
    wait_for("the clear task to land", 240, || w.landed(clear));
    assert!(!w.landed(held), "the frozen task must wait for the fix");
}
