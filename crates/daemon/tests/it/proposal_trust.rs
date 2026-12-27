// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 2414: an agent's filing takes the lowest trust in its ancestry. A filing from an
//! `Outside` task, or from a task filed under one, is `Outside`, proposed and recorded with
//! source `outside`, however it is marked and whatever `[proposals]` says. Nothing here asserts
//! on timing.

use crate::principals::{call, live_run_of, served, token, Served};
use crate::support::*;
use mason_core::*;
use mason_daemon::proposals::{self, Filing};
use mason_daemon::Daemon;
use serde_json::{json, Value};
use std::sync::Arc;

fn world(extra: &str) -> (Scratch, Arc<Daemon>, ProjectId) {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project("scratch", "true", extra);
    let d = s.start();
    mason_daemon::attention::pause(&d, "", "claims", "test", 3600).unwrap();
    let pid = d.project_id_by_name("scratch").unwrap();
    (s, d, pid)
}

fn filing(from: TaskId, project: ProjectId, title: &str) -> Filing {
    Filing {
        from_task: Some(from),
        project,
        title: title.into(),
        body: format!("{title}: a distinct problem body for this test."),
        evidence: "src/lib.rs:12 shows the problem".into(),
        blocks_task: true,
        explored: false,
        estimate: None,
        lookback: None,
    }
}

fn outside_parent(d: &Arc<Daemon>) -> TaskId {
    file_task_as(
        d,
        "Reporter's issue",
        "Text from outside.",
        true,
        TrustSource::Outside,
        false,
    )
}

fn assert_outside_proposed(d: &Arc<Daemon>, t: TaskId, parent: TaskId) {
    let task = task_of(d, t);
    assert_eq!(task.trust, TrustSource::Outside);
    assert_eq!(task.state, State::Proposed);
    assert!(steps_run(d, t).is_empty());
    let row = d.store.proposal(t.0).unwrap().unwrap();
    assert_eq!(row.source, "outside");
    assert!(
        row.decided_by
            .contains(&format!("inherited outside trust from #{}", parent.0)),
        "{}",
        row.decided_by
    );
}

#[test]
fn a_blocking_filing_from_an_outside_task_is_outside_and_proposed() {
    let (_s, d, pid) = world("");
    let parent = outside_parent(&d);
    let a = proposals::file(&d, &filing(parent, pid, "Alpha problem in the parser")).unwrap();
    assert!(a.proposed);
    assert_outside_proposed(&d, a.task, parent);
    // Approving it, its agent's filing is outside and proposed too.
    d.emit(EventKind::Approved { task: a.task }).unwrap();
    let b = proposals::file(&d, &filing(a.task, pid, "Beta flaw in the scheduler")).unwrap();
    assert!(b.proposed);
    assert_outside_proposed(&d, b.task, a.task);
}

#[test]
fn an_owner_agent_filing_follows_the_policy() {
    let (_s, d, pid) = world("");
    let parent = file_task_as(
        &d,
        "Agent task",
        "Own text.",
        true,
        TrustSource::OwnerAgent,
        false,
    );
    let a = proposals::file(&d, &filing(parent, pid, "Gamma problem in the parser")).unwrap();
    assert!(!a.proposed);
    assert_eq!(task_of(&d, a.task).trust, TrustSource::OwnerAgent);
    assert_eq!(d.store.proposal(a.task.0).unwrap().unwrap().source, "agent");
}

#[test]
fn a_policy_that_queues_outside_work_does_not_queue_inherited_outside_trust() {
    let (_s, d, pid) =
        world("[proposals]\noutside_blocks = \"queued\"\noutside_normal = \"queued\"\n");
    let parent = outside_parent(&d);
    let a = proposals::file(&d, &filing(parent, pid, "Delta problem in the parser")).unwrap();
    assert!(a.proposed);
    assert_outside_proposed(&d, a.task, parent);
}

/// A `POST /proposals` with the run token of a live step of a task of `trust`.
fn agent_of(s: &Served, trust: TrustSource) -> (TaskId, impl Fn(Value) -> (u16, Value) + '_) {
    let own = file_task_as(&s.d, "The agent's own", "body", false, trust, false);
    let (_, run) = live_run_of(&s.d, own);
    let tok = token(s, run);
    let file = move |body: Value| {
        let hdr = [("x-mason-run-token", tok.as_str())];
        call(s.port, "POST", "/proposals", &hdr, &body)
    };
    (own, file)
}

fn proposal(title: &str) -> Value {
    json!({
        "title": title,
        "body": format!("{title}: a distinct problem body for this test."),
        "evidence": "src/lib.rs:12 shows the problem",
    })
}

fn with(mut body: Value, key: &str, v: impl Into<Value>) -> Value {
    body[key] = v.into();
    body
}

#[test]
fn a_step_agent_files_only_as_its_own_task() {
    let s = served("");
    let other = file_task(&s.d, "Another task");
    let (own, file) = agent_of(&s, TrustSource::Outside);
    let tasks = || s.d.world().unwrap().tasks.len();
    let before = tasks();
    let alpha = proposal("Alpha problem in the parser");
    for body in [
        with(alpha.clone(), "task", other.0),
        with(alpha.clone(), "task", "not a number"),
        with(alpha.clone(), "project", "scratch"),
    ] {
        let (code, out) = file(body);
        assert_eq!(code, 403, "{out}");
    }
    assert_eq!(tasks(), before, "a refused filing files nothing");

    for body in [
        alpha,
        with(proposal("Beta flaw in the scheduler"), "task", own.0),
    ] {
        let (code, out) = file(body);
        assert_eq!(code, 200, "{out}");
        let t = TaskId(out["task"].as_u64().unwrap());
        assert_outside_proposed(&s.d, t, own);
    }
}

#[test]
fn the_owner_may_still_name_any_task() {
    let s = served("");
    let parent = outside_parent(&s.d);
    let secret = owner_secret_in(&s.d.cfg.data_dir);
    let file = |body: Value| {
        let hdr = [("x-mason-secret", secret.as_str())];
        call(s.port, "POST", "/proposals", &hdr, &body)
    };
    let (code, out) = file(with(
        proposal("Gamma problem in the parser"),
        "task",
        parent.0,
    ));
    assert_eq!(code, 200, "{out}");
    let t = TaskId(out["task"].as_u64().unwrap());
    assert_outside_proposed(&s.d, t, parent);
    let (code, out) = file(with(
        proposal("Delta flaw in the scheduler"),
        "project",
        "scratch",
    ));
    assert_eq!(code, 200, "{out}");
}
