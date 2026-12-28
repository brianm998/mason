// SPDX-License-Identifier: GPL-3.0-or-later

//! #3125 (throughput plan D2): a debt records what it owes. A skip stores the pick the skipped
//! step would have run (suites, exit scripts, the tests the change adds) and the task's head; the
//! commit the task lands is recorded when it lands; the repay task lists the owed list as its
//! acceptance criteria; an older debt with no list owes its scope. Nothing here depends on time.

use crate::support;
use mason_core::*;
use mason_daemon::suites;
use mason_daemon::Daemon;
use mason_landing::git;
use serde_json::json;
use std::sync::Arc;
use support::*;

const DEF: &str = r#"schema = 1
start = "develop"

[resource.compile]
count = 1

[step.develop]
type = "agent"
category = "developing"
next = "test"

[step.test]
type = "test"
category = "testing"
suites = ["checks"]
uses = { compile = 1 }
on_red = "develop"
max_rounds = 4
next = "land"

[step.land]
type = "landing"
category = "landing"

[suite.checks]
command = "sh checks.sh"
parser = "tap"
min_tests = 1
level = "unit"
"#;

fn world() -> (Scratch, Arc<Daemon>, TaskId) {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project("scratch", "true", "");
    s.push_files(
        &[
            (".mason/mason.toml", DEF),
            ("checks.sh", "echo 1..1\necho 'ok 1 - a'\n"),
        ],
        "setup",
    );
    let d = s.start_with(|c| c.debt_interval = std::time::Duration::ZERO);
    mason_daemon::attention::pause(&d, "", "claims", "test", 3600).unwrap();
    let pid = d.project_id_by_name("scratch").unwrap();
    let a = d
        .emit(EventKind::TaskFiled {
            project: pid,
            title: "t".into(),
            body: "b".into(),
            priority: Priority::Normal,
            trust: TrustSource::Owner,
            explored: false,
            proposed: false,
            blockers: vec![],
            not_before: None,
        })
        .unwrap();
    let t = a
        .effects
        .iter()
        .find_map(|e| match e {
            Effect::TaskCreated { task } => Some(*task),
            _ => None,
        })
        .unwrap();
    (s, d, t)
}

fn project(d: &Arc<Daemon>) -> mason_daemon::config::ProjectCfg {
    d.project(d.project_id_by_name("scratch").unwrap())
        .unwrap()
        .clone()
}

/// Give the task a branch off the base with one commit that adds a test and an exit script.
/// Returns the branch's head.
fn branch_with_change(d: &Arc<Daemon>, t: TaskId) -> String {
    let p = project(d);
    let wt = tempfile::tempdir().unwrap();
    let dir = wt.path().join("wt");
    let dir_s = dir.to_string_lossy().to_string();
    git::run(
        &p.path,
        &[
            "worktree",
            "add",
            "-b",
            &p.branch(t.0),
            &dir_s,
            &p.base_ref(),
        ],
    )
    .unwrap();
    std::fs::create_dir_all(dir.join("tests")).unwrap();
    std::fs::create_dir_all(dir.join("scripts/exit")).unwrap();
    std::fs::write(
        dir.join("tests/owed_one.rs"),
        "#[test]\nfn it_is_owed() {}\n\nfn helper() {}\n",
    )
    .unwrap();
    std::fs::write(dir.join("scripts/exit/s9999.sh"), "exit 0\n").unwrap();
    git::run(&dir, &["add", "-A"]).unwrap();
    git::run(
        &dir,
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-qm",
            "change",
        ],
    )
    .unwrap();
    let head = git::run(&dir, &["rev-parse", "HEAD"])
        .unwrap()
        .trim()
        .to_string();
    git::run(&p.path, &["worktree", "remove", "--force", &dir_s]).unwrap();
    head
}

fn row(d: &Arc<Daemon>, id: u64) -> mason_store::DebtRow {
    d.store.debt(id).unwrap().unwrap()
}

#[test]
fn a_skipped_test_step_records_the_tests_it_would_have_run() {
    let (_s, d, t) = world();
    let head = branch_with_change(&d, t);
    let id = suites::skip(&d, t, "step:test", "owed", "brian", false).unwrap();
    let r = row(&d, id);
    let lines: Vec<&str> = r.owed.lines().collect();
    assert!(lines.contains(&"suite:checks"), "{}", r.owed);
    assert!(lines.contains(&"exit:s9999"), "{}", r.owed);
    assert!(lines.contains(&"test:owed_one::it_is_owed"), "{}", r.owed);
    // A fn that is not a test is not owed, and the head is the task's.
    assert!(!r.owed.contains("helper"), "{}", r.owed);
    assert_eq!(r.head, head);
}

#[test]
fn a_debt_records_its_tasks_landed_commit() {
    let (_s, d, t) = world();
    let head = branch_with_change(&d, t);
    let id = suites::skip(&d, t, "suite:checks", "owed", "brian", false).unwrap();
    assert_eq!(row(&d, id).landed, "");
    suites::after_landing(&d, t);
    assert_eq!(row(&d, id).landed, head);
    // The owed list written at the skip is kept.
    assert!(row(&d, id).owed.contains("suite:checks"));
}

#[test]
fn a_repay_task_lists_the_owed_tests_as_its_acceptance_criteria() {
    let (_s, d, t) = world();
    branch_with_change(&d, t);
    let id = suites::skip(&d, t, "step:test", "owed", "brian", false).unwrap();
    let body = mason_daemon::repay::body_for(&row(&d, id), &["checks".into()], "main");
    assert!(body.contains("Acceptance criteria"), "{body}");
    assert!(body.contains("suite `checks` is green"), "{body}");
    assert!(body.contains("exit script `s9999` passes"), "{body}");
    assert!(
        body.contains("test `owed_one::it_is_owed` passes"),
        "{body}"
    );
    assert!(body.contains(&row(&d, id).head), "{body}");
}

#[test]
fn an_old_debt_without_a_list_owes_its_scope() {
    let (_s, d, t) = world();
    let id = d
        .store
        .add_debt(t.0, "scratch", "suite:checks", "old", "brian", false, 0)
        .unwrap();
    let r = row(&d, id);
    assert_eq!((r.owed.as_str(), r.head.as_str()), ("", ""));
    let body = mason_daemon::repay::body_for(&r, &["checks".into()], "main");
    assert!(
        body.contains("suite `checks` are green on a commit of main"),
        "{body}"
    );
    assert!(!body.contains("passes"), "{body}");
}
