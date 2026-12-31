// SPDX-License-Identifier: GPL-3.0-or-later

//! s246: a red the base has too is not the task's. The task waits in its test step (wait class
//! `base-red`), one urgent task is filed for the base, and when the base turns green the new base
//! is folded in and the step runs again. A red the base does not have still sends the task back.

use crate::support;
use mason_core::*;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;
use support::*;

const GOOD_CHECKS: &str = "#!/bin/sh\necho \"1..4\"\necho \"ok 1 - a\"\necho \"ok 2 - b\"\necho \"ok 3 - c\"\necho \"ok 4 - d\"\n";
/// What proves nothing: one test where three are needed.
const THIN_CHECKS: &str = "#!/bin/sh\necho \"1..1\"\necho \"ok 1 - a\"\n";

const DEFINITION: &str = r#"schema = 1
start = "develop"

[resource.compile]
count = 1

[resource.test-suite]
count = 1

[step.develop]
type = "agent"
category = "developing"
next = "test"

[step.test]
type = "test"
category = "testing"
uses = { compile = 1, test-suite = 1 }
suites = ["checks"]
on_red = "develop"
max_rounds = 3
next = "land"

[suite.checks]
build = "grep -q fixed broken.txt || { echo \"compiling\"; echo \"error[E0001]: the base does not build at $PWD/src.rs:1:2\"; exit 1; }"
command = "sh checks.sh"
parser = "tap"
min_tests = 3
level = "unit"

[step.land]
type = "landing"
category = "landing"
"#;

fn commit(cmd: &str, msg: &str) -> Value {
    json!([
        {"sh": format!("{cmd} && git add -A && git -c user.name=t -c user.email=t@t commit -qm '{msg}'")},
        {"call": {"tool": "submit_change", "args": {"summary": msg, "head": "$HEAD"}}}
    ])
}

fn start(change: &str, base_files: &[(&str, &str)]) -> (Scratch, Arc<mason_daemon::Daemon>) {
    let s = Scratch::new(
        "false",
        json!({"steps": {"develop": [commit(change, "change")]}}),
    );
    let mut files: Vec<(&str, &str)> = vec![(".mason/mason.toml", DEFINITION)];
    files.extend_from_slice(base_files);
    s.push_files(&files, "project setup");
    let d = s.start_with(|c| {
        c.env_retry = Duration::from_millis(200);
        c.base_red_poll = Duration::from_millis(200);
    });
    (s, d)
}

fn waits(d: &Arc<mason_daemon::Daemon>, class: &str) -> Vec<String> {
    d.store
        .read_since(0, 100_000)
        .unwrap()
        .iter()
        .filter_map(|e| match &e.event.kind {
            EventKind::WaitStarted {
                on, class: Some(c), ..
            } if c == class => Some(on.clone()),
            _ => None,
        })
        .collect()
}

fn filed(d: &Arc<mason_daemon::Daemon>) -> Vec<Task> {
    d.world()
        .unwrap()
        .tasks
        .values()
        .filter(|t| t.title.contains("` is red on "))
        .cloned()
        .collect()
}

fn develop_runs(d: &Arc<mason_daemon::Daemon>, t: TaskId) -> usize {
    steps_run(d, t).iter().filter(|s| *s == "develop").count()
}

#[test]
fn a_vacuous_run_the_base_also_has_waits_and_runs_again_once_the_base_is_green() {
    let (s, d) = start(
        "echo hi > hello.txt && echo x > u-$(basename \"$PWD\").txt",
        &[("broken.txt", "fixed"), ("checks.sh", THIN_CHECKS)],
    );
    let t = file_task_as(
        &d,
        "Vacuous",
        "Please do it.",
        true,
        TrustSource::Owner,
        false,
    );
    wait_for("the base-red wait", 120, || {
        !waits(&d, "base-red").is_empty()
    });
    let on = waits(&d, "base-red").remove(0);
    assert!(
        on.contains("`checks` is red on ") && on.contains(" too: "),
        "{on}"
    );
    // One task for the base, urgent; the waiting task was neither sent back nor failed.
    let f = filed(&d);
    assert_eq!(
        f.len(),
        1,
        "{:?}",
        f.iter().map(|t| &t.title).collect::<Vec<_>>()
    );
    assert!(f[0].title.ends_with("it runs no tests"), "{}", f[0].title);
    assert_eq!(f[0].priority, Priority::Urgent);
    assert_eq!(state_of(&d, t), State::Testing);
    assert_eq!(develop_runs(&d, t), 1, "no send-back, no round spent");
    // The base is mended: the new base is folded in and the step runs again.
    s.push_files(&[("checks.sh", GOOD_CHECKS)], "mend the base");
    wait_state(&d, t, State::Landed, 120);
    assert_eq!(develop_runs(&d, t), 1, "still no send-back");
    assert_eq!(filed(&d).len(), 1, "one task, not one per look");
    let note = mason_daemon::basecheck::recorded(&d.task_dir(t)).join("\n");
    assert!(
        note.contains("was red on") && note.contains("is green"),
        "{note}"
    );
    assert!(
        d.store.base_red(t.0).unwrap().is_none(),
        "the wait is cleared"
    );
}

#[test]
fn a_build_the_base_also_fails_the_same_way_waits_and_a_second_task_files_nothing_more() {
    let (s, d) = start(
        "echo hi > hello.txt && echo x > u-$(basename \"$PWD\").txt",
        &[("broken.txt", "broken"), ("checks.sh", GOOD_CHECKS)],
    );
    let a = file_task_as(
        &d,
        "First",
        "Please do it.",
        true,
        TrustSource::Owner,
        false,
    );
    let b = file_task_as(
        &d,
        "Second",
        "Please do it.",
        true,
        TrustSource::Owner,
        false,
    );
    let report = || {
        format!(
            "{}\n{}\n{}",
            describe_task(&d, a),
            describe_task(&d, b),
            describe_batches(&d)
        )
    };
    wait_for_reporting(
        "both to wait",
        180,
        || waits(&d, "base-red").len() >= 2,
        report,
    );
    // Only the fix tasks this build failure caused: a later filing must not change the count.
    let f: Vec<Task> = filed(&d)
        .into_iter()
        .filter(|t| t.title.contains("error[E0001]: the base does not build"))
        .collect();
    assert_eq!(
        f.len(),
        1,
        "one task per normalised first error: {:?}",
        f.iter().map(|t| &t.title).collect::<Vec<_>>()
    );
    assert!(
        f[0].title.contains("error[E0001]: the base does not build"),
        "{}",
        f[0].title
    );
    assert_eq!(develop_runs(&d, a), 1);
    assert_eq!(develop_runs(&d, b), 1);
    s.push_files(&[("broken.txt", "fixed")], "mend the base");
    wait_for_reporting(
        "both to land",
        360,
        || state_of(&d, a) == State::Landed && state_of(&d, b) == State::Landed,
        report,
    );
}

/// 2026-11-17: the monitor's "Skip testing for all" sent an empty step for rows waiting in
/// `base-red`, and the daemon refused it. An empty step now means the task's test step.
#[test]
fn a_skip_with_no_step_name_ends_the_base_red_wait_and_records_the_debt() {
    let (_s, d) = start(
        "echo hi > hello.txt && echo x > u-$(basename \"$PWD\").txt",
        &[("broken.txt", "broken"), ("checks.sh", GOOD_CHECKS)],
    );
    let t = file_task_as(
        &d,
        "Skipped",
        "Please do it.",
        true,
        TrustSource::Owner,
        false,
    );
    wait_for("the base-red wait", 180, || {
        !waits(&d, "base-red").is_empty()
    });
    assert!(d.store.base_red(t.0).unwrap().is_some());
    let debt = mason_daemon::suites::skip(&d, t, "step:", "base is red", "owner", false).unwrap();
    wait_for("the wait to end", 120, || {
        d.store.base_red(t.0).unwrap().is_none()
    });
    let debts = d.store.debts(Some(t.0), true).unwrap();
    let row = debts.iter().find(|x| x.id == debt).unwrap();
    assert_eq!(row.scope, "step:test", "the empty step is the test step");
    let ended = d
        .store
        .read_since(0, 100_000)
        .unwrap()
        .iter()
        .any(|e| matches!(&e.event.kind, EventKind::WaitEnded { task } if *task == t));
    assert!(ended, "the wait ended");
}

#[test]
fn a_build_red_only_on_the_branch_is_still_sent_back() {
    // The base builds; the change breaks it.
    let (_s, d) = start(
        "echo broken > broken.txt && echo x > u-$(basename \"$PWD\").txt",
        &[("broken.txt", "fixed"), ("checks.sh", GOOD_CHECKS)],
    );
    let t = file_task_as(
        &d,
        "Breaks",
        "Please do it.",
        true,
        TrustSource::Owner,
        false,
    );
    wait_for("the send-back to develop", 180, || develop_runs(&d, t) >= 2);
    assert!(waits(&d, "base-red").is_empty());
    assert!(filed(&d).is_empty());
}

/// One case, skipped, and exit status 1: a red that names no test (the keylapse `corpus-small`).
const SKIPPED_CHECKS: &str =
    "#!/bin/sh\necho \"1..1\"\necho \"ok 1 - corpus # SKIP no corpus\"\nexit 1\n";

/// Suites that build and run in one command, so the step holds one lease for both.
const NO_BUILD: &str = r#"schema = 1
start = "develop"

[resource.compile]
count = 1

[resource.test-suite]
count = 1

[step.develop]
type = "agent"
category = "developing"
next = "test"

[step.test]
type = "test"
category = "testing"
uses = { compile = 1, test-suite = 1 }
suites = ["checks", "other"]
on_red = "develop"
max_rounds = 3
next = "land"

[suite.checks]
command = "sh checks.sh"
parser = "tap"
level = "unit"

[suite.other]
command = "sh other.sh"
parser = "tap"
level = "unit"

[step.land]
type = "landing"
category = "landing"
"#;

fn start_without_build(change: &str, checks: &str) -> (Scratch, Arc<mason_daemon::Daemon>) {
    start(
        change,
        &[
            (".mason/mason.toml", NO_BUILD),
            ("checks.sh", checks),
            ("other.sh", GOOD_CHECKS),
        ],
    )
}

fn file(d: &Arc<mason_daemon::Daemon>, title: &str) -> TaskId {
    file_task_as(d, title, "Please do it.", true, TrustSource::Owner, false)
}

#[test]
fn a_nameless_red_without_a_build_waits_until_the_base_drops_the_suite() {
    let (s, d) = start_without_build(
        "echo hi > hello.txt && echo x > u-$(basename \"$PWD\").txt",
        SKIPPED_CHECKS,
    );
    let a = file(&d, "First");
    let b = file(&d, "Second");
    let report = || format!("{}\n{}", describe_task(&d, a), describe_task(&d, b));
    wait_for_reporting(
        "both to wait",
        180,
        || waits(&d, "base-red").len() >= 2,
        report,
    );
    let f = filed(&d);
    assert_eq!(
        f.len(),
        1,
        "{:?}",
        f.iter().map(|t| &t.title).collect::<Vec<_>>()
    );
    assert_eq!(develop_runs(&d, a), 1, "no send-back, no round spent");
    assert_eq!(develop_runs(&d, b), 1);
    // The suite stays red; the base takes it out of the step.
    let dropped = NO_BUILD.replace(r#"["checks", "other"]"#, r#"["other"]"#);
    s.push_files(&[(".mason/mason.toml", &dropped)], "drop the suite");
    wait_for_reporting(
        "both to land",
        360,
        || state_of(&d, a) == State::Landed && state_of(&d, b) == State::Landed,
        report,
    );
    assert_eq!(develop_runs(&d, a), 1);
    assert_eq!(develop_runs(&d, b), 1);
    assert!(d.store.base_red(a.0).unwrap().is_none());
}

#[test]
fn a_nameless_red_without_a_build_only_on_the_branch_is_sent_back() {
    let (_s, d) = start_without_build(
        "printf 'exit 1\\n' > checks.sh && echo x > u-$(basename \"$PWD\").txt",
        GOOD_CHECKS,
    );
    let t = file(&d, "Breaks");
    wait_for("the send-back to develop", 180, || develop_runs(&d, t) >= 2);
    assert!(waits(&d, "base-red").is_empty());
    assert!(filed(&d).is_empty());
}

#[test]
fn a_task_that_drops_the_broken_suite_goes_on_with_it_excused() {
    let (_s, d) = start_without_build(
        "sed 's/\"checks\", //' .mason/mason.toml > m && mv m .mason/mason.toml",
        SKIPPED_CHECKS,
    );
    let t = file(&d, "Drops");
    // A `.mason/` change waits for the owner before its tests.
    wait_for("the hold", 180, || d.store.hold(t.0).unwrap().is_some());
    let owner = &d.cfg.owner_names[0];
    assert!(mason_daemon::selfguard::approve(&d, t, owner).unwrap());
    let notes =
        || std::fs::read_to_string(d.task_dir(t).join("test-notes.txt")).unwrap_or_default();
    wait_for_reporting(
        "the step to go on",
        180,
        || notes().contains("checks: excused, red on "),
        || describe_task(&d, t),
    );
    assert!(waits(&d, "base-red").is_empty(), "it waits for nothing");
    assert!(filed(&d).is_empty());
    assert_eq!(develop_runs(&d, t), 1);
}
