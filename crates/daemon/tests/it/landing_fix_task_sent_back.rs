// SPDX-License-Identifier: GPL-3.0-or-later

//! #2920: the base is red until the base-fix task lands. When the fix task's batch is red on the
//! base alone, the fix did not fix it: the task goes back with the real errors and no new freeze
//! is raised. A red with a vacuous suite, or one named suite that is green at the base, is not the
//! base's.

use crate::support;
use mason_daemon::landing::{red_is_vacuous, reproduces_at_base, RedShape};
use std::collections::{BTreeMap, BTreeSet};
use support::lw::*;
use support::*;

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

[suite.lint]
command = "sh lintcheck.sh"
parser = "regex"
pass_regex = '^$'
fail_regex = '^error'
min_tests = 1
level = "landing"
"#;

const LINT: &str = r#"#!/bin/sh
if [ -n "$(find . -name base.red -not -path "./.git/*")" ]; then echo "error: the base is red"; exit 1; fi
echo "lint clean"
"#;

#[test]
fn a_fix_task_red_on_the_base_goes_back_with_the_log_and_raises_no_new_freeze() {
    let w = world(
        "window = \"60s\"\nmax_size = 1\n[[tier]]\nname = \"lint\"\nsuites = [\"lint\"]\n",
        &[
            (".mason/mason.toml", DEFINITION),
            ("lintcheck.sh", LINT),
            ("base.red", "1"),
        ],
    );
    let fix = w.task_with("the fix", &[("x/fix.txt", "1")], |w, t| {
        w.d.store
            .set_freeze("scratch", "the base is red", Some(t.0), 1)
            .unwrap();
    });
    wait_for("the fix task to go back", 240, || {
        w.sent_back(fix).is_some()
    });
    let why = w.sent_back(fix).unwrap();
    assert!(!why.contains("red on the base alone"), "{why}");
    assert!(!w.landed(fix));
    let freezes = w.d.store.freezes().unwrap();
    assert_eq!(freezes.len(), 1, "{freezes:?}");
    assert_eq!(freezes[0].reason, "the base is red");
    assert_eq!(freezes[0].fix_task, Some(fix.0));
}

fn shape(failed: &[&str], failing: &[(&str, &[&str])], errors: &[(&str, &str)]) -> RedShape {
    RedShape {
        failed: failed
            .iter()
            .map(|s| s.to_string())
            .collect::<BTreeSet<_>>(),
        failing: failing
            .iter()
            .map(|(s, t)| (s.to_string(), t.iter().map(|x| x.to_string()).collect()))
            .collect::<BTreeMap<_, _>>(),
        errors: errors
            .iter()
            .map(|(s, e)| (s.to_string(), e.to_string()))
            .collect(),
    }
}

#[test]
fn one_vacuous_red_and_one_named_red_green_at_the_base_is_not_base_red() {
    let batch = shape(
        &["unit", "build"],
        &[("unit", &["a::t"])],
        &[("build", "`build` proved nothing: 0 test(s) ran")],
    );
    assert!(red_is_vacuous(&batch));
    // The named suite is red at the base, the vacuous one is not: not every red reproduces.
    let base_failed = BTreeSet::from(["unit".to_string()]);
    let base_failing = BTreeMap::from([("unit".to_string(), vec!["a::t".to_string()])]);
    assert!(!reproduces_at_base(&batch, &base_failed, &base_failing));
    // A named suite that is green at the base does not reproduce either.
    let named = shape(&["unit"], &[("unit", &["a::t"])], &[]);
    assert!(!reproduces_at_base(
        &named,
        &BTreeSet::new(),
        &BTreeMap::new()
    ));
    // Every suite named and red there: it does.
    assert!(reproduces_at_base(&named, &base_failed, &base_failing));
}
