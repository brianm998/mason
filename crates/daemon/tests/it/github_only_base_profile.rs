// SPDX-License-Identifier: GPL-3.0-or-later

//! #3737: a `github_only` suite never runs on a node, and a base profile is neither placed under
//! the task's workflow restriction nor kept when it was made where the suite may not run.

use crate::gha_hop::{status, world, NID, ON};
use crate::support::*;
use mason_core::*;
use mason_daemon::place::{self, Mode};
use mason_daemon::remote::{self, Fail, Outcome, StopWhy};
use mason_daemon::{node_exec, nodes};
use mason_landing::git;
use mason_testing::{ParserKind, Suite};
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;

#[test]
fn a_base_profile_ignores_the_tasks_workflow_edit() {
    let (_s, d) = world(ON);
    d.broker.set_pool_units(&nodes::resource(NID), 2);
    d.nodes.seed(NID, "marmot", status(0, false));
    let pid = d.project_id_by_name("scratch").unwrap();
    let p = d.project(pid).unwrap();
    let wt = p.worktree(&d.cfg, 42);
    git::run(
        &p.path,
        &[
            "worktree",
            "add",
            "--detach",
            &wt.to_string_lossy(),
            &p.base_ref(),
        ],
    )
    .unwrap();
    std::fs::create_dir_all(wt.join(".github/workflows")).unwrap();
    std::fs::write(wt.join(".github/workflows/edited.yml"), "on: push\n").unwrap();

    let mut suite = Suite::new("ios-unit", "make ios-test", ParserKind::Regex);
    suite.github_only = true;
    let task = place::facts_for(&d, "scratch", Some(42), &suite);
    assert!(task.workflow_edit_unapproved);
    assert!(place::decide(&task).waits_for_approval());

    let at_base = place::facts_for(&d, "scratch", Some(42), &suite.at_base());
    assert!(!at_base.workflow_edit_unapproved);
    assert_eq!(at_base.global, Mode::Remote);
    assert!(place::decide(&at_base).is_github());
}

const DEFINITION: &str = r#"schema = 1
start = "develop"

[resource.test-suite]
count = 1

[step.develop]
type = "agent"
category = "developing"
next = "test"

[step.test]
type = "test"
category = "testing"
uses = { test-suite = 1 }
suites = ["checks"]
on_red = "develop"
max_rounds = 3
next = "land"

[suite.checks]
command = "sh checks.sh"
parser = "tap"
min_tests = 3
level = "unit"
github_only = true

[step.land]
type = "landing"
category = "landing"
"#;

/// One test where three are needed: a vacuous run.
const THIN_CHECKS: &str = "#!/bin/sh\necho \"1..1\"\necho \"ok 1 - a\"\n";

fn start(change: &str) -> (Scratch, Arc<mason_daemon::Daemon>) {
    let s = Scratch::new(
        "false",
        json!({"steps": {"develop": [json!([
            {"sh": format!("{change} && git add -A && git -c user.name=t -c user.email=t@t commit -qm change")},
            {"call": {"tool": "submit_change", "args": {"summary": "change", "head": "$HEAD"}}}
        ])]}}),
    );
    s.push_files(
        &[
            (".mason/mason.toml", DEFINITION),
            ("checks.sh", THIN_CHECKS),
        ],
        "project setup",
    );
    let d = s.start_with(|c| c.env_retry = Duration::from_millis(200));
    (s, d)
}

#[test]
fn the_node_executor_refuses_a_github_only_suite() {
    let (s, d) = start("echo hi > hello.txt");
    let pid = d.project_id_by_name("scratch").unwrap();
    let p = d.project(pid).unwrap();
    let suite = d.current_def(pid).testing.suite("checks").unwrap().clone();
    assert!(suite.github_only);
    let spec = remote::spec_for(
        "scratch",
        "t0r1-u-checks",
        Some(&suite),
        "sh checks.sh",
        Duration::from_secs(60),
        &[],
        "node",
        "",
    );
    let logs = tempfile::tempdir().unwrap();
    let approval = place::wait_nid(place::AWAITS_APPROVAL);
    let nodes_wait = place::wait_nid("");
    for want in [None, Some("n1"), Some(&*nodes_wait), Some(&*approval)] {
        // A stop ends a wrongly begun wait, so a missing guard fails and does not hang.
        let r = node_exec::execute(
            &d,
            want,
            &spec,
            &p.path,
            &p.base_ref(),
            logs.path(),
            &|| Some(StopWhy::Skipped),
            &mut |_, _| {},
        );
        let Err(Fail::Error(e)) = r else {
            panic!("{want:?}: not refused: {r:?}");
        };
        let why = remote::environmental(&e).expect("an outage, not a verdict");
        assert!(why.contains("github_only"), "{why}");
        assert_eq!(
            why.contains(place::WAITS_FOR_WORKFLOW_APPROVAL),
            want == Some(&*approval),
            "{why}"
        );
    }
    let r = node_exec::start(&d, None, &spec, &p.path, &p.base_ref(), logs.path());
    assert!(matches!(r, Err(Fail::Error(_))), "{r:?}");
    // A suite without the key is not refused.
    let mut other = spec.clone();
    other.suite = "other".into();
    let r = node_exec::execute(
        &d,
        Some(&nodes_wait),
        &other,
        &p.path,
        &p.base_ref(),
        logs.path(),
        &|| Some(StopWhy::Skipped),
        &mut |_, _| {},
    );
    assert!(matches!(r, Ok(Outcome::Stopped(StopWhy::Skipped))), "{r:?}");
    drop(s);
}

/// The project has no `[remote_runs]`, so the `github_only` suite is left on this machine: a
/// place it forbids. Its red there is no fact about the base.
#[test]
fn a_profile_from_a_forbidden_place_is_not_stored() {
    let (_s, d) = start("echo hi > hello.txt");
    let t = file_task_as(
        &d,
        "Forbidden",
        "Please do it.",
        true,
        TrustSource::Owner,
        false,
    );
    wait_for("the send-back", 120, || {
        steps_run(&d, t).iter().filter(|s| *s == "develop").count() >= 2
    });
    let kept = d.store.baseline_profiles("checks").unwrap();
    assert!(kept.iter().all(|(_, _, _, complete)| !complete), "{kept:?}");
    assert!(d.store.base_red(t.0).unwrap().is_none());
}
