// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 2202: `mason task submit`. A pushed hand-made branch becomes a task that starts at the
//! test step and lands; one that changes a workflow lands without a wait and with the base's
//! workflows, or under `[self] holds = "owner"` waits for the owner first and then runs with its
//! own workflow; an unpushed, merged or task-owned branch is refused. State is polled.

use crate::support;
use mason_core::*;
use mason_daemon::Daemon;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::Arc;
use support::lw::*;
use support::*;

fn post(d: &Arc<Daemon>, who: &str, path: &str, body: Value) -> (u16, Value) {
    let d = d.clone();
    let (who, path) = (who.to_string(), path.to_string());
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async move {
            use tower::ServiceExt;
            let req = axum::http::Request::builder()
                .method("POST")
                .uri(path)
                .header("content-type", "application/json")
                .header("x-mason-as", who)
                .body(axum::body::Body::from(body.to_string()))
                .unwrap();
            let resp = mason_daemon::http::api_router(d)
                .oneshot(req)
                .await
                .unwrap();
            let status = resp.status().as_u16();
            let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
                .await
                .unwrap();
            (
                status,
                serde_json::from_slice(&bytes).unwrap_or(Value::Null),
            )
        })
}

fn world_open() -> W {
    world_open_with("")
}

/// [`world_open`], with `extra` added to the project's registration.
fn world_open_with(extra: &'static str) -> W {
    let w = world_full(
        "mode = \"direct\"\nwindow = \"0s\"\n",
        &|_| extra.to_string(),
        &[],
        "true",
        true,
    );
    // The test places no task itself: let the scheduler admit the submitted one.
    mason_daemon::attention::resume(&w.d, "", "claims").unwrap();
    w
}

fn owner(w: &W) -> String {
    w.d.cfg.owner_names[0].clone()
}

/// A clone of the remote where a hand-made branch is made; `push` sends it to the remote.
fn hand(s: &Scratch, branch: &str, files: &[(&str, &str)], push: bool) -> PathBuf {
    let dir = s
        .root
        .path()
        .join(format!("hand-{}", branch.replace('/', "-")));
    sh(
        s.root.path(),
        &[
            "clone",
            "-q",
            s.origin.to_str().unwrap(),
            dir.to_str().unwrap(),
        ],
    );
    sh(&dir, &["checkout", "-q", "-b", branch]);
    for (p, body) in files {
        let f = dir.join(p);
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(f, body).unwrap();
    }
    if !files.is_empty() {
        sh(&dir, &["add", "-A"]);
        sh(
            &dir,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-qm",
                "hand-made change",
            ],
        );
    }
    if push {
        sh(&dir, &["push", "-q", "origin", branch]);
    }
    dir
}

fn submit(w: &W, branch: &str) -> (u16, Value) {
    post(
        &w.d,
        &owner(w),
        "/tasks/submit",
        json!({"project": "scratch", "branch": branch}),
    )
}

#[test]
fn a_pushed_branch_becomes_a_task_that_starts_at_test_and_lands() {
    let w = world_open();
    hand(&w.s, "fix/hand", &[("hand.txt", "made by hand\n")], true);
    let (code, r) = submit(&w, "fix/hand");
    assert_eq!(code, 200, "{r}");
    let t = TaskId(r["task"].as_u64().unwrap());
    wait_for("it to land", 120, || w.landed(t));
    // It ran the test step and nothing before it, and carries the change.
    let steps = steps_run(&w.d, t);
    assert!(steps.iter().any(|s| s == "test"), "{steps:?}");
    assert!(
        !steps.iter().any(|s| s == "develop" || s == "explore"),
        "{steps:?}"
    );
    assert_eq!(sh(&w.s.origin, &["show", "main:hand.txt"]), "made by hand");
    // And it records who submitted it and from which branch.
    let o: std::collections::BTreeMap<String, String> =
        w.d.store.task_overrides(t.0).unwrap().into_iter().collect();
    assert_eq!(o["submit.branch"], "fix/hand");
    assert_eq!(o["submit.by"], owner(&w));
    assert_eq!(o["submit.review"], "1");
}

#[test]
fn an_unpushed_merged_or_task_owned_branch_is_refused() {
    let w = world_open();
    hand(&w.s, "local/only", &[("a.txt", "a\n")], false);
    let (code, r) = submit(&w, "local/only");
    assert_eq!(code, 404, "{r}");
    assert!(
        r["error"].as_str().unwrap().contains("not on origin"),
        "{r}"
    );
    // Pushed, but with nothing the base lacks.
    hand(&w.s, "already/merged", &[], true);
    let (code, r) = submit(&w, "already/merged");
    assert_eq!(code, 409, "{r}");
    assert!(
        r["error"].as_str().unwrap().contains("already merged"),
        "{r}"
    );
    // A task's own branch.
    let (code, r) = submit(&w, "mason/scratch/t1");
    assert_eq!(code, 409, "{r}");
    assert!(
        r["error"]
            .as_str()
            .unwrap()
            .contains("belongs to a MASON task"),
        "{r}"
    );
    // Nothing was filed for any of them.
    assert!(w.d.world().unwrap().tasks.is_empty());
}

#[test]
fn skipping_review_is_the_owners_alone() {
    let w = world_open();
    hand(&w.s, "fix/quick", &[("q.txt", "q\n")], true);
    let body = json!({"project": "scratch", "branch": "fix/quick", "review": false});
    let (code, r) = post(&w.d, "mallory", "/tasks/submit", body.clone());
    assert_eq!(code, 403, "{r}");
    assert!(w.d.world().unwrap().tasks.is_empty());
    let (code, r) = post(&w.d, &owner(&w), "/tasks/submit", body);
    assert_eq!(code, 200, "{r}");
    let t = r["task"].as_u64().unwrap();
    assert!(mason_daemon::submit::skips_review(&w.d, t));
}

#[test]
fn under_holds_owner_a_branch_that_changes_a_workflow_waits_for_the_owner_and_then_runs_its_own() {
    let w = world_open_with("[self]\nholds = \"owner\"\nreview = \"owner\"\n");
    hand(
        &w.s,
        "fix/workflow",
        &[(".github/workflows/ci.yml", "name: ci-fixed\n")],
        true,
    );
    let (code, r) = submit(&w, "fix/workflow");
    assert_eq!(code, 200, "{r}");
    let t = TaskId(r["task"].as_u64().unwrap());
    wait_for("the hold on the workflow change", 60, || {
        w.d.store.hold(t.0).unwrap().is_some()
    });
    let hold = w.d.store.hold(t.0).unwrap().unwrap();
    assert!(
        hold.reasons.contains(".github/workflows/ci.yml"),
        "{}",
        hold.reasons
    );
    assert_eq!(hold.approved_by, None);
    // Not approved: nothing runs from the branch's workflows, and it has not landed.
    assert!(!mason_daemon::submit::workflows_from_branch(&w.d, t.0));
    assert!(!w.landed(t));
    assert!(!steps_run(&w.d, t).is_empty());
    // The owner approves it in advance; the test step goes on and the branch's workflows count.
    let (code, r) = post(
        &w.d,
        &owner(&w),
        &format!("/tasks/{}/approve-protected", t.0),
        json!({"on": true}),
    );
    assert_eq!(code, 200, "{r}");
    assert!(mason_daemon::submit::workflows_from_branch(&w.d, t.0));
    wait_for("it to land", 120, || w.landed(t));
    assert_eq!(
        sh(&w.s.origin, &["show", "main:.github/workflows/ci.yml"]),
        "name: ci-fixed"
    );
}

#[test]
fn by_default_a_branch_that_changes_a_workflow_lands_without_a_wait_and_with_the_base_workflows() {
    let w = world_open();
    hand(
        &w.s,
        "fix/workflow",
        &[(".github/workflows/ci.yml", "name: ci-fixed\n")],
        true,
    );
    let (code, r) = submit(&w, "fix/workflow");
    assert_eq!(code, 200, "{r}");
    let t = TaskId(r["task"].as_u64().unwrap());
    // No `[self]`, so `holds = "review"`: the protected change is recorded, not waited on.
    wait_for("it to land", 120, || w.landed(t));
    let hold = w.d.store.hold(t.0).unwrap().unwrap();
    assert!(
        hold.reasons.contains(".github/workflows/ci.yml"),
        "{}",
        hold.reasons
    );
    assert_eq!(
        hold.approved_by.as_deref(),
        Some(mason_daemon::submit::REVIEWED)
    );
    // Nobody approved it, so its own workflows never ran in its checks.
    assert!(!mason_daemon::submit::workflows_from_branch(&w.d, t.0));
    assert_eq!(
        sh(&w.s.origin, &["show", "main:.github/workflows/ci.yml"]),
        "name: ci-fixed"
    );
}

#[test]
fn the_cli_hands_a_pushed_branch_over_and_the_task_appears_at_the_test_step() {
    // The project's test command holds the step open, so the task is seen where it starts.
    let s = Scratch::new("sleep 120", json!({"steps": {}}));
    hand(&s, "fix/cli", &[("cli.txt", "from the cli\n")], true);
    let mut m = s.masond(&[], &[]);
    s.wait_daemon(&mut m);
    let out = s.mason_ok(&["task", "submit", "fix/cli", "--project", "scratch"]);
    let id: u64 = out
        .split("task #")
        .nth(1)
        .and_then(|r| r.split(|c: char| !c.is_ascii_digit()).next())
        .and_then(|n| n.parse().ok())
        .unwrap_or_else(|| panic!("no task id in {out:?}"));
    s.wait_task(id, "testing", 120);
    let v = s.task_json(id);
    assert_eq!(v["step"], "test", "{v:#}");
    assert_eq!(v["route"], "flag", "{v:#}");
    assert_eq!(v["submitted"]["branch"], "fix/cli", "{v:#}");
    assert_eq!(v["submitted"]["review"], true, "{v:#}");
    // An unpushed branch is refused with the way out.
    hand(&s, "fix/unpushed", &[("u.txt", "u\n")], false);
    let o = s.mason(&["task", "submit", "fix/unpushed", "--project", "scratch"]);
    assert!(!o.status.success());
    assert!(String::from_utf8_lossy(&o.stderr).contains("git push origin fix/unpushed"));
    s.mason_ok(&["task", "cancel", &id.to_string()]);
}
