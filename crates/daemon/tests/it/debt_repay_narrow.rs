// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]

//! #3288: a repay task runs only what its debt owes (its `suite:` lines; for an old debt, what
//! its task's landing diff selects), keeps the suites that passed on the same tree across
//! attempts, and takes a suite that only ran out of time for unfinished, not red. State is
//! polled; nothing here checks how long anything took.

use crate::support;
use mason_core::*;
use mason_daemon::Daemon;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::Arc;
use support::*;

fn def() -> String {
    r#"schema = 1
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
suites = ["alpha", "beta"]
on_red = "develop"
max_rounds = 4
next = "land"
uses = { compile = 1 }

[step.land]
type = "landing"
category = "landing"

[suite.alpha]
command = "sh alpha.sh"
parser = "tap"
min_tests = 1
level = "unit"

[suite.beta]
command = "sh beta.sh"
parser = "regex"
pass_regex = '^PASS (.+)$'
fail_regex = '^FAIL (.+)$'
min_tests = 1
level = "unit"

[impact]
"a/**" = ["alpha"]
"b/**" = ["beta"]
"#
    .to_string()
}

/// What beta does, by files outside the repository (so the tree never changes): `ok` or a
/// `fixed.txt` in the checkout makes it pass; `late` makes it report a script that never started;
/// neither is a red with no test named.
fn beta_body(ctl: &std::path::Path) -> String {
    let c = ctl.display();
    format!(
        "if [ -f {c}/ok ] || [ -f fixed.txt ]; then echo 'PASS b'; exit 0; fi\n\
         if [ -f {c}/late ]; then echo 'FAIL s1 (not run: out of time; run again)'; exit 1; fi\n\
         echo boom\nexit 1\n"
    )
}

struct World {
    _s: Scratch,
    d: Arc<Daemon>,
    log: PathBuf,
    ctl: PathBuf,
    _dir: tempfile::TempDir,
}

impl World {
    fn runs(&self, suite: &str) -> usize {
        std::fs::read_to_string(&self.log)
            .unwrap_or_default()
            .lines()
            .filter(|l| *l == suite)
            .count()
    }
}

/// `files` are pushed with the project; `before_start` may add more to the origin first.
fn world(files: &[(&str, &str)], script: Value, before_start: impl FnOnce(&Scratch)) -> World {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("runs.log");
    let alpha = format!(
        "echo alpha >> {}\necho 1..1\necho 'ok 1 - a'\n",
        log.display()
    );
    let beta = format!("echo beta >> {}\n{}", log.display(), beta_body(dir.path()));
    let s = Scratch::new("false", script);
    let mut all: Vec<(&str, String)> = vec![
        (".mason/mason.toml", def()),
        ("alpha.sh", alpha),
        ("beta.sh", beta),
    ];
    all.extend(files.iter().map(|(a, b)| (*a, b.to_string())));
    let refs: Vec<(&str, &str)> = all.iter().map(|(a, b)| (*a, b.as_str())).collect();
    s.push_files(&refs, "project setup");
    before_start(&s);
    let d = s.start_with(|c| c.debt_pay = mason_daemon::config::DebtPay::Repay);
    World {
        _s: s,
        d,
        log,
        ctl: dir.path().to_path_buf(),
        _dir: dir,
    }
}

fn ok(w: &World) {
    std::fs::write(w.ctl.join("ok"), "go").unwrap();
}

fn debt(w: &World, owed: &str) -> u64 {
    let id =
        w.d.store
            .add_debt(1, "scratch", "step:test", "owed", "brian", false, 1)
            .unwrap();
    if !owed.is_empty() {
        w.d.store.set_debt_owed(id, owed, "head").unwrap();
    }
    id
}

fn pay(d: &Arc<Daemon>, debt: u64) -> Value {
    let d = d.clone();
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async move {
            use tower::ServiceExt;
            let req = axum::http::Request::builder()
                .method("POST")
                .uri(format!("/debts/{debt}/run"))
                .header("content-type", "application/json")
                .header("x-mason-as", "brian")
                .body(axum::body::Body::from("{}"))
                .unwrap();
            let resp = mason_daemon::http::api_router(d)
                .oneshot(req)
                .await
                .unwrap();
            let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
                .await
                .unwrap();
            serde_json::from_slice(&bytes).unwrap_or(Value::Null)
        })
}

fn status(d: &Arc<Daemon>, debt: u64) -> String {
    d.store.debt(debt).unwrap().unwrap().status
}

fn repay_task(a: &Value) -> TaskId {
    TaskId(a["repay_task"].as_u64().expect("the repay task's id"))
}

/// Wait for the task to stop at the owner (failed or needing attention).
fn wait_stopped(d: &Arc<Daemon>, t: TaskId) {
    wait_for("the repay task to stop", 180, || {
        matches!(state_of(d, t), State::NeedsAttention | State::Failed)
    });
}

#[test]
fn a_repay_runs_only_the_suites_its_debt_owes() {
    let w = world(&[], json!({"steps": {}}), |_| {});
    ok(&w);
    let id = debt(&w, "suite:alpha");
    let t = repay_task(&pay(&w.d, id));
    wait_state(&w.d, t, State::Landed, 180);
    assert_eq!(status(&w.d, id), "paid");
    assert_eq!(w.runs("alpha"), 1);
    assert_eq!(w.runs("beta"), 0);
}

#[test]
fn a_repay_of_an_old_debt_narrows_from_the_landing_diff() {
    // The task's merge on the base touched only `a/`, which the impact map gives to alpha.
    let w = world(&[], json!({"steps": {}}), |s| {
        let branch = "mason/scratch/t1";
        let dir = s.repo.parent().unwrap().join("pusher");
        let git = |args: &[&str]| {
            let mut v = vec!["-c", "user.name=t", "-c", "user.email=t@t"];
            v.extend_from_slice(args);
            sh(&dir, &v)
        };
        git(&["checkout", "-q", "-b", branch]);
        std::fs::create_dir_all(dir.join("a")).unwrap();
        std::fs::write(dir.join("a/x.txt"), "x\n").unwrap();
        git(&["add", "-A"]);
        git(&["commit", "-q", "-m", "task change"]);
        git(&["checkout", "-q", "main"]);
        git(&[
            "merge",
            "-q",
            "--no-ff",
            branch,
            "-m",
            &format!("Merge branch '{branch}'"),
        ]);
        git(&["push", "-q", "origin", "HEAD:main"]);
    });
    let id = debt(&w, "");
    let t = repay_task(&pay(&w.d, id));
    wait_state(&w.d, t, State::Landed, 180);
    assert_eq!(status(&w.d, id), "paid");
    assert_eq!(w.runs("alpha"), 1);
    assert_eq!(w.runs("beta"), 0);
}

#[test]
fn a_repay_with_no_owed_list_and_no_diff_runs_the_whole_scope() {
    let w = world(&[], json!({"steps": {}}), |_| {});
    ok(&w);
    let id = debt(&w, "");
    let t = repay_task(&pay(&w.d, id));
    wait_state(&w.d, t, State::Landed, 180);
    assert_eq!(status(&w.d, id), "paid");
    assert_eq!(w.runs("alpha"), 1);
    assert_eq!(w.runs("beta"), 1);
}

#[test]
fn a_repay_skips_a_suite_already_green_on_the_same_tree() {
    let w = world(&[], json!({"steps": {}}), |_| {});
    ok(&w);
    let (one, both) = (debt(&w, "suite:alpha"), debt(&w, "suite:alpha\nsuite:beta"));
    let t = repay_task(&pay(&w.d, one));
    wait_state(&w.d, t, State::Landed, 180);
    assert_eq!(w.runs("alpha"), 1);
    let t = repay_task(&pay(&w.d, both));
    wait_state(&w.d, t, State::Landed, 180);
    assert_eq!(status(&w.d, both), "paid");
    // Alpha was green for this tree already; only beta ran for the second debt.
    assert_eq!(w.runs("alpha"), 1);
    assert_eq!(w.runs("beta"), 1);
}

#[test]
fn a_repay_after_a_restart_continues_at_the_first_unfinished_suite() {
    // Beta ends unfinished on the first attempt; the second attempt is a new run in a new
    // worktree of the same tree, and it starts at beta.
    // Diagnoses are on: the first attempt is canceled under its own (see below).
    let w = world(&[], json!({"steps": {}}), |s| {
        s.write_project("scratch", "false", "diagnose = true")
    });
    std::fs::write(w.ctl.join("late"), "x").unwrap();
    let id = debt(&w, "suite:alpha\nsuite:beta");
    let first = repay_task(&pay(&w.d, id));
    wait_stopped(&w.d, first);
    assert_eq!(w.runs("alpha"), 1);
    let beta_first = w.runs("beta");
    assert!(beta_first >= 1);
    w.d.emit(EventKind::Canceled {
        task: first,
        delete_branch: true,
    })
    .unwrap();
    wait_for("the first attempt to be canceled", 180, || {
        state_of(&w.d, first) == State::Canceled
    });
    std::fs::remove_file(w.ctl.join("late")).unwrap();
    ok(&w);
    let second = repay_task(&pay(&w.d, id));
    assert_ne!(first, second);
    wait_for_reporting(
        "the second attempt to end",
        400,
        || {
            matches!(
                state_of(&w.d, second),
                State::Landed | State::NeedsAttention | State::Failed
            )
        },
        || describe_task(&w.d, second),
    );
    // Canceling the first attempt under its diagnosis must not hold the project's claims: the
    // agent CLI is fine, its directory went with the task.
    let pid = w.d.project_id_by_name("scratch").unwrap();
    assert_eq!(mason_daemon::agentbin::why(&w.d, pid), None);
    // Alpha passed on this tree already: the new attempt does not run it again.
    assert_eq!(w.runs("alpha"), 1, "{}", describe_task(&w.d, second));
    let _ = beta_first;
}

#[test]
fn an_out_of_time_exit_scripts_result_leaves_the_debt_open_and_sends_no_fix_task() {
    let w = world(&[], json!({"steps": {}}), |_| {});
    std::fs::write(w.ctl.join("late"), "x").unwrap();
    let id = debt(&w, "suite:beta");
    let t = repay_task(&pay(&w.d, id));
    wait_stopped(&w.d, t);
    assert_eq!(status(&w.d, id), "open");
    // It never went to develop: only the test step ran.
    assert_eq!(steps_run(&w.d, t), vec!["test"]);
}

#[test]
fn a_red_suite_in_a_repay_still_sends_the_task_to_develop() {
    // Beta is red with no test named; the agent adds fixed.txt and the fixed run pays.
    let script = json!({"steps": {"develop": [[{"sh": "echo x > fixed.txt && echo x > u-$(basename \"$PWD\").txt && git add -A && git -c user.name=t -c user.email=t@t commit -qm fix"},
        {"call": {"tool": "submit_change", "args": {"summary": "fix", "head": "$HEAD"}}}]]}});
    let w = world(&[], script, |_| {});
    let id = debt(&w, "suite:beta");
    let t = repay_task(&pay(&w.d, id));
    wait_state(&w.d, t, State::Landed, 240);
    assert_eq!(steps_run(&w.d, t)[..2], ["test", "develop"]);
    assert_eq!(status(&w.d, id), "paid");
    assert_eq!(w.runs("alpha"), 0);
}
