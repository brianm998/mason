// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]

//! #3126 (throughput plan D5): a repay run that is red only on tests the known-red ledger holds
//! with an open fix task waits for that task (a diagnosis wait) instead of going to develop, and
//! runs again when the fix lands. A red outside the ledger goes to develop as before. State is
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
    #[allow(dead_code)]
    started: PathBuf,
    #[allow(dead_code)]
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

fn file_fix(d: &Arc<Daemon>) -> TaskId {
    let pid = d.project_id_by_name("scratch").unwrap();
    let mk = |title: &str, proposed: bool, blockers: Vec<TaskId>| {
        let a = d
            .emit(EventKind::TaskFiled {
                project: pid,
                title: title.into(),
                body: String::new(),
                priority: Priority::Normal,
                trust: TrustSource::Owner,
                explored: false,
                proposed,
                blockers,
                not_before: None,
            })
            .unwrap();
        a.effects
            .iter()
            .find_map(|e| match e {
                Effect::TaskCreated { task } => Some(*task),
                _ => None,
            })
            .unwrap()
    };
    // Open for as long as the test wants: it waits behind a proposed task nobody approves.
    let gate = mk("gate", true, vec![]);
    mk("base fix", false, vec![gate])
}

fn hold_in_ledger(d: &Arc<Daemon>, fix: TaskId) {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    d.store
        .ledger_seen_red_with(
            "checks",
            "hello",
            "base",
            "abc",
            now,
            "boom",
            "scratch",
            now + 86_400_000,
        )
        .unwrap();
    d.store.ledger_set_fix("checks", "hello", fix.0).unwrap();
}

#[test]
fn a_repay_run_red_only_on_ledger_tests_waits_for_their_fix_task() {
    let w = world(false, false, json!({"steps": {}}));
    let fix = file_fix(&w.d);
    hold_in_ledger(&w.d, fix);
    let debt = debt(&w, 1);
    let a = pay(&w.d, debt);
    let t = TaskId(a["repay_task"].as_u64().unwrap());
    wait_state(&w.d, t, State::Failed, 120);
    let waits = w.d.store.diagnosis_waits().unwrap();
    assert_eq!(
        waits.iter().filter(|x| x.0 == t.0 && x.1 == fix.0).count(),
        1,
        "{waits:?}"
    );
    // It did not go to develop, and the debt is still owed.
    assert_eq!(steps_run(&w.d, t), vec!["test"]);
    assert_eq!(status(&w.d, debt), "open");
    let why = task_of(&w.d, t).failure.unwrap_or_default();
    assert!(why.contains(&format!("fix task #{}", fix.0)), "{why}");
}

#[test]
fn the_waiting_repay_task_runs_again_when_the_fix_lands() {
    let w = world(false, false, json!({"steps": {}}));
    let fix = file_fix(&w.d);
    hold_in_ledger(&w.d, fix);
    let debt = debt(&w, 1);
    let a = pay(&w.d, debt);
    let t = TaskId(a["repay_task"].as_u64().unwrap());
    wait_state(&w.d, t, State::Failed, 120);
    // The fix lands on the base, then its task closes.
    w.s.push_files(&[("hello.txt", "hello\n")], "the fix");
    w.d.emit(EventKind::ClosedNoChange {
        task: fix,
        reason: "landed".into(),
    })
    .unwrap();
    mason_daemon::diagcause::pass_waits(&w.d);
    wait_state(&w.d, t, State::Landed, 120);
    assert_eq!(status(&w.d, debt), "paid");
    assert!(w.d.store.diagnosis_waits().unwrap().is_empty());
}

#[test]
fn a_red_outside_the_ledger_goes_to_develop() {
    let script = json!({"steps": {"develop": [commit(
        "echo hello > hello.txt && echo x > u-$(basename \"$PWD\").txt", "add hello")]}});
    // The red names no test: nothing in the ledger holds it, though a fix task is open.
    let w = world_with(false, false, script, true);
    let fix = file_fix(&w.d);
    hold_in_ledger(&w.d, fix);
    let debt = debt(&w, 1);
    let a = pay(&w.d, debt);
    let t = TaskId(a["repay_task"].as_u64().unwrap());
    wait_state(&w.d, t, State::Landed, 180);
    assert_eq!(steps_run(&w.d, t)[..2], ["test", "develop"]);
    assert!(w.d.store.diagnosis_waits().unwrap().is_empty());
    assert_eq!(status(&w.d, debt), "paid");
}
