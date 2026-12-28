// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]

//! #3119 (throughput plan D1): paying a debt files a repay task that travels the pipeline. It
//! starts at the test step, runs exactly what the debt owes as task work, pays the debt and
//! closes with no change on green, and goes to develop with the failing output on red. State is
//! polled; nothing here checks how long anything took.

use crate::support;
use mason_core::*;
use mason_daemon::Daemon;
use serde_json::{json, Value};
use std::path::PathBuf;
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
on_red = "develop"
max_rounds = 4
next = "land"
uses = { compile = 1 }

[step.land]
type = "landing"
category = "landing"

[suite.checks]
command = "sh checks.sh"
parser = "tap"
min_tests = 3
level = "unit"
"#;

/// Three tests; `hello` needs hello.txt. While `hold` is not a file, the suite waits for it, and
/// it says it started by writing `started`.
fn checks(started: &std::path::Path, hold: &std::path::Path, nameless: bool) -> String {
    if nameless {
        // Red with no test named, so nothing can be excused or held by the ledger.
        return format!(
            "#!/bin/sh\necho x > {s}\nwhile [ ! -f {h} ] && kill -0 {owner} 2>/dev/null; do sleep 0.1; done\n\
             if [ -f hello.txt ]; then echo 1..3; echo ok 1 - alpha; echo ok 2 - hello; \
             echo ok 3 - gamma; exit 0; fi\necho boom\nexit 1\n",
            s = started.display(),
            h = hold.display(), owner = std::process::id()
        );
    }
    format!(
        "#!/bin/sh\necho x > {s}\nwhile [ ! -f {h} ] && kill -0 {owner} 2>/dev/null; do sleep 0.1; done\n\
         echo 1..3\necho ok 1 - alpha\n\
         if [ -f hello.txt ]; then echo 'ok 2 - hello'; else echo 'not ok 2 - hello'; fi\n\
         echo ok 3 - gamma\n\
         [ -f hello.txt ] || exit 1\nexit 0\n",
        s = started.display(),
        h = hold.display(), owner = std::process::id()
    )
}

struct World {
    s: Scratch,
    d: Arc<Daemon>,
    started: PathBuf,
    hold: PathBuf,
    _dir: tempfile::TempDir,
}

/// A project whose develop tip has hello.txt (`green`) or lacks it, with a debt per `debts`.
/// `held`: the suite waits until `hold` exists.
fn world(green: bool, held: bool, script: Value) -> World {
    world_with(green, held, script, false)
}

fn world_with(green: bool, held: bool, script: Value, nameless: bool) -> World {
    let dir = tempfile::tempdir().unwrap();
    let started = dir.path().join("started");
    let hold = dir.path().join("hold");
    if !held {
        std::fs::write(&hold, "go").unwrap();
    }
    let s = Scratch::new("false", script);
    let mut files: Vec<(&str, String)> = vec![
        (".mason/mason.toml", DEF.to_string()),
        ("checks.sh", checks(&started, &hold, nameless)),
    ];
    if green {
        files.push(("hello.txt", "hello\n".to_string()));
    }
    let refs: Vec<(&str, &str)> = files.iter().map(|(a, b)| (*a, b.as_str())).collect();
    s.push_files(&refs, "project setup");
    let d = s.start();
    World {
        s,
        d,
        started,
        hold,
        _dir: dir,
    }
}

fn debt(w: &World, task: u64) -> u64 {
    w.d.store
        .add_debt(
            task,
            "scratch",
            "suite:checks",
            "owed",
            "brian",
            false,
            task,
        )
        .unwrap()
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

fn commit(cmd: &str, msg: &str) -> Value {
    json!([
        {"sh": format!("{cmd} && git add -A && git -c user.name=t -c user.email=t@t commit -qm '{msg}'")},
        {"call": {"tool": "submit_change", "args": {"summary": msg, "head": "$HEAD"}}}
    ])
}

#[test]
fn paying_a_debt_files_one_repay_task_that_starts_at_the_test_step() {
    let w = world(true, false, json!({"steps": {}}));
    let debt = debt(&w, 1);
    let a = pay(&w.d, debt);
    assert_eq!(a["filed"], json!(true), "{a}");
    let t = TaskId(a["repay_task"].as_u64().expect("the repay task's id"));
    // The task names the debt, its scope and its task, and lists what must be green.
    let task = task_of(&w.d, t);
    assert_eq!(
        task.title,
        format!("Repay debt #{debt}: suite:checks of #1")
    );
    assert!(task.body.contains("Acceptance criteria"), "{}", task.body);
    assert!(task.body.contains("suite `checks`"), "{}", task.body);
    // The queue the debt-pay thread drains is not used.
    assert_eq!(w.d.debt_pay_queue.position(debt), None);
    wait_state(&w.d, t, State::Landed, 120);
    // It ran the test step and nothing before it.
    assert_eq!(steps_run(&w.d, t), vec!["test"]);
}

#[test]
fn a_green_repay_run_pays_the_debt_and_closes_with_no_change() {
    let w = world(true, false, json!({"steps": {}}));
    let debt = debt(&w, 1);
    let a = pay(&w.d, debt);
    let t = TaskId(a["repay_task"].as_u64().unwrap());
    wait_state(&w.d, t, State::Landed, 120);
    assert_eq!(task_of(&w.d, t).landed, Some(LandedOutcome::ClosedNoChange));
    let row = w.d.store.debt(debt).unwrap().unwrap();
    assert_eq!(row.status, "paid");
    assert!(
        row.how.contains(&format!("repay task #{}", t.0)),
        "{}",
        row.how
    );
    // Nothing was merged: the base still has no commit from the task.
    let log = sh(&w.s.origin, &["log", "--format=%s", "main"]);
    assert!(!log.contains("repay"), "{log}");
}

#[test]
fn a_red_repay_run_goes_to_develop_with_the_failing_output() {
    // The tip lacks hello.txt, so `hello` is red; the agent adds it and the fixed run pays.
    let script = json!({"steps": {"develop": [commit(
        "echo hello > hello.txt && echo x > u-$(basename \"$PWD\").txt", "add hello")]}});
    // The red names no test, so the known-red ledger cannot hold it (#3126).
    let w = world_with(false, false, script, true);
    let debt = debt(&w, 1);
    let a = pay(&w.d, debt);
    let t = TaskId(a["repay_task"].as_u64().unwrap());
    wait_state(&w.d, t, State::Landed, 180);
    assert_eq!(steps_run(&w.d, t)[..2], ["test", "develop"]);
    // The agent was given the failing output.
    let fb = std::fs::read_to_string(w.d.task_dir(t).join("feedback-history.txt")).unwrap();
    assert!(fb.contains("still owed"), "{fb}");
    // The task landed its fix, and the fixed run paid the debt.
    assert_eq!(task_of(&w.d, t).landed, Some(LandedOutcome::Merged));
    let row = w.d.store.debt(debt).unwrap().unwrap();
    assert_eq!(row.status, "paid");
    assert!(row.how.contains("fixed branch"), "{}", row.how);
}

#[test]
fn a_repay_task_is_never_yielded_to_waiting_work() {
    let w = world(true, true, json!({"steps": {}}));
    let debt = debt(&w, 1);
    let a = pay(&w.d, debt);
    let t = TaskId(a["repay_task"].as_u64().unwrap());
    wait_for("the suite to start", 120, || w.started.exists());
    // It holds its slot as task work, not in the debts band.
    let snap = w.d.broker.snapshot().to_string();
    assert!(
        snap.contains(&format!("debt #{debt} (as task work)")),
        "{snap}"
    );
    // Nothing registered it to be stopped: a yield to waiting work finds no run to stop.
    for key in [format!("repay{debt}-1"), format!("debt{debt}-1")] {
        assert!(!mason_daemon::suites::yield_run(&key, "waiting"), "{key}");
        assert!(!mason_daemon::suites::yield_pending(&key), "{key}");
    }
    assert_eq!(mason_daemon::suites::debt_yielded(debt), None);
    std::fs::write(&w.hold, "go").unwrap();
    wait_state(&w.d, t, State::Landed, 120);
    assert_eq!(status(&w.d, debt), "paid");
}

#[test]
fn a_second_pay_request_names_the_open_repay_task() {
    let w = world(true, true, json!({"steps": {}}));
    let (one, other) = (debt(&w, 1), debt(&w, 2));
    let a = pay(&w.d, one);
    let t = a["repay_task"].as_u64().unwrap();
    wait_for("the suite to start", 120, || w.started.exists());
    let again = pay(&w.d, one);
    assert_eq!(again["repay_task"], json!(t), "{again}");
    assert_eq!(again["filed"], json!(false), "{again}");
    // Another debt gets a task of its own.
    let b = pay(&w.d, other);
    assert_eq!(b["filed"], json!(true), "{b}");
    assert_ne!(b["repay_task"], json!(t), "{b}");
    std::fs::write(&w.hold, "go").unwrap();
    wait_state(&w.d, TaskId(t), State::Landed, 120);
    wait_state(
        &w.d,
        TaskId(b["repay_task"].as_u64().unwrap()),
        State::Landed,
        120,
    );
    // Paid: a further request says so and files nothing.
    let done = pay(&w.d, one);
    assert_eq!(done["paid"], json!(true), "{done}");
    assert!(done.get("repay_task").is_none(), "{done}");
}
