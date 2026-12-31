// SPDX-License-Identifier: GPL-3.0-or-later

//! Decision 1447: nothing restarts a task that is making progress. Automated actors are refused
//! by the fact that shows the progress; nobody retries a member of a running landing batch; the
//! owner restarts a running step only with the confirmation. Gates are files the test makes, and
//! what counts as recent progress is set by configuration: nothing here asserts a duration.

use crate::support;
use mason_core::*;
use mason_daemon::{health, Daemon};
use serde_json::{json, Value};
use std::sync::Arc;
use support::lw::*;
use support::*;

fn post(d: &Arc<Daemon>, who: &str, client: &str, t: TaskId, body: Value) -> (u16, String) {
    let d = d.clone();
    let (who, client) = (who.to_string(), client.to_string());
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async move {
            use tower::ServiceExt;
            let req = axum::http::Request::builder()
                .method("POST")
                .uri(format!("/tasks/{}/retry", t.0))
                .header("content-type", "application/json")
                .header("x-mason-as", who)
                .header("x-mason-client", client)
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
            (status, String::from_utf8_lossy(&bytes).into_owned())
        })
}

/// The health session takes `action` on `t`; what it is told back.
fn health_acts(d: &Arc<Daemon>, action: &str, t: TaskId) -> String {
    let pid = d.project_id_by_name("scratch").unwrap();
    let sid = d
        .store
        .add_owner_session(None, "health", "default", "health", 1)
        .unwrap();
    health::apply(
        d,
        sid,
        pid,
        &json!({"summary": "s", "acted": [{"action": action, "task": t.0, "reason": "stuck"}]}),
        mason_daemon::daemon::now_ms(),
    );
    let msgs = d.store.owner_messages(sid, 0).unwrap();
    msgs.into_iter()
        .map(|m| m.text)
        .collect::<Vec<_>>()
        .join("\n")
}

fn runs(d: &Arc<Daemon>, t: TaskId) -> usize {
    let w = d.world().unwrap();
    w.step_runs.values().filter(|r| r.task == t).count()
}

fn owner(d: &Arc<Daemon>) -> String {
    d.cfg.owner_names[0].clone()
}

#[test]
fn a_member_of_a_running_batch_is_retried_by_nobody_and_the_batch_lands() {
    let gate = tempfile::tempdir().unwrap();
    let go = gate.path().join("go");
    let checks = format!(
        "#!/bin/sh\nif [ \"$1\" = integration ]; then while [ ! -f {} ] && kill -0 {owner} 2>/dev/null; do sleep 0.1; done; fi\n\
         echo \"1..1\"\necho \"ok 1 - $1\"\n",
        go.display(), owner = std::process::id()
    );
    let w = world(
        "window = \"600s\"\nmax_size = 2\n[[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n",
        &[("checks.sh", &checks)],
    );
    let a = w.task("a", &[("x/a", "a")]);
    let b = w.task("b", &[("x/b", "b")]);
    wait_for("the batch to be verifying both", 180, || {
        w.d.landing().in_batch(a)
            && w.d.landing().in_batch(b)
            && w.d
                .store
                .batches(Some("scratch"), 10)
                .unwrap()
                .iter()
                .any(|r| r.finished_at.is_none() && r.phase == "verifying")
    });
    let batch = w.d.store.batches(Some("scratch"), 10).unwrap()[0].id;
    let named = format!("#{} is in batch #{batch}, which is verifying", a.0);
    let before = runs(&w.d, a);

    let told = health_acts(&w.d, "restart_round", a);
    assert!(told.contains("refused") && told.contains(&named), "{told}");
    // The command that would have the same effect is refused too.
    let told = health_acts(&w.d, "release_holder", a);
    assert!(told.contains("refused") && told.contains(&named), "{told}");
    for body in [json!({}), json!({"to": "develop", "restart": true})] {
        let (code, said) = post(&w.d, &owner(&w.d), "cli", a, body);
        assert_eq!(code, 409, "{said}");
        assert!(said.contains(&named), "{said}");
    }
    assert_eq!(runs(&w.d, a), before, "no retry was made");

    std::fs::write(go, "").unwrap();
    wait_for("both to land", 180, || w.landed(a) && w.landed(b));
}

#[test]
fn a_task_queued_to_land_is_not_restarted_by_health() {
    let w = world(
        "window = \"600s\"\nmax_size = 5\n[[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n",
        &[],
    );
    let a = w.task("queued", &[("x/a", "a")]);
    wait_for("the task to be queued", 180, || {
        w.d.landing()
            .queued(w.d.project_id_by_name("scratch").unwrap())
            .contains(&a)
    });
    let before = runs(&w.d, a);
    let told = health_acts(&w.d, "restart_round", a);
    assert!(told.contains("is queued to land"), "{told}");
    assert_eq!(runs(&w.d, a), before);
}

#[test]
fn a_task_waiting_for_capacity_is_not_restarted_by_health_and_a_failed_one_is_retried() {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project("scratch", "true", "");
    let d = s.start();
    mason_daemon::attention::pause(&d, "", "claims", "test", 3600).unwrap();
    let t = file_task(&d, "waits");
    d.emit(EventKind::Admitted {
        task: t,
        entry: None,
    })
    .unwrap();
    d.emit(EventKind::StepFailed {
        task: t,
        reason: "r".into(),
        class: None,
        cause: None,
    })
    .unwrap();
    // The health action `retry` takes a failed task as before.
    let told = health_acts(&d, "retry", t);
    assert!(told.contains("retried from"), "{told}");
    let before = runs(&d, t);
    d.emit(EventKind::WaitStarted {
        task: t,
        on: "compile slot".into(),
        class: None,
    })
    .unwrap();
    for action in ["restart_round", "release_holder"] {
        let told = health_acts(&d, action, t);
        assert!(
            told.contains("is waiting for capacity (compile slot)"),
            "{told}"
        );
    }
    assert_eq!(runs(&d, t), before);
}

#[test]
fn a_task_whose_own_mason_run_waits_for_a_slot_is_not_restarted_by_health() {
    // By the facts the held agent is silent, as in `health_restarts_a_round_that_shows_no_progress`.
    let (_s, d, t, _gate) = developing(Some(0));
    let _run = crate::health_slot_wait::queued_run(&d, t);
    let before = runs(&d, t);
    for action in ["restart_round", "release_holder"] {
        let told = health_acts(&d, action, t);
        assert!(
            told.contains("is waiting for capacity (its `mason run`: "),
            "{told}"
        );
    }
    assert_eq!(runs(&d, t), before);
}

#[test]
fn every_automated_ask_retries_a_failed_task() {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project("scratch", "true", "");
    let d = s.start();
    mason_daemon::attention::pause(&d, "", "claims", "test", 3600).unwrap();
    for auto in [true, false] {
        let t = file_task(&d, "failed");
        d.emit(EventKind::Admitted {
            task: t,
            entry: None,
        })
        .unwrap();
        d.emit(EventKind::StepFailed {
            task: t,
            reason: "r".into(),
            class: None,
            cause: None,
        })
        .unwrap();
        let ask = mason_daemon::http::RetryAsk {
            auto,
            ..Default::default()
        };
        assert!(mason_daemon::http::retry_task(&d, t.0, ask).is_ok());
    }
}

/// A developing task whose agent is held at a gate: a live run.
fn developing(silent_ms: Option<u64>) -> (Scratch, Arc<Daemon>, TaskId, tempfile::TempDir) {
    let gate = tempfile::tempdir().unwrap();
    let held = json!([
        {"sh": format!("while [ ! -f {} ] && kill -0 {owner} 2>/dev/null; do sleep 0.05; done", gate.path().join("go").display(), owner = std::process::id())},
        {"say": "done"}
    ]);
    let s = Scratch::new(
        "true",
        json!({"steps": {"explore": [explore_turn()], "develop": [held]}}),
    );
    let d = s.start_with(|c| {
        if let Some(ms) = silent_ms {
            c.health.limits.host_silent_ms = ms;
        }
    });
    let t = file_task(&d, "working");
    wait_for("the agent to be working", 60, || {
        state_of(&d, t) == State::Developing
            && d.has_job_for_task(t)
            && d.world().unwrap().tasks[&t].activity == Activity::Running
    });
    (s, d, t, gate)
}

#[test]
fn a_live_agent_is_restarted_only_by_the_owner_with_the_confirmation() {
    let (_s, d, t, _gate) = developing(None);
    let before = runs(&d, t);
    let told = health_acts(&d, "restart_round", t);
    assert!(told.contains("has a live run"), "{told}");
    let seen = mason_daemon::http::latest_run(&d.world().unwrap(), t);
    // Naming the run it saw is no confirmation, and an agent is not the owner.
    let (code, said) = post(&d, &owner(&d), "monitor", t, json!({"seen": seen}));
    assert_eq!(code, 409, "{said}");
    assert!(said.contains("--restart"), "{said}");
    let own = format!("agent:{}", t.0);
    let (code, said) = post(&d, &owner(&d), &own, t, json!({"restart": true}));
    assert_eq!(code, 409, "{said}");
    assert!(said.contains("has a live run"), "{said}");
    // Another task's agent may not retry this one at all.
    let other = format!("agent:{}", t.0 + 1);
    let (code, said) = post(&d, &owner(&d), &other, t, json!({"restart": true}));
    assert_eq!(code, 403, "{said}");
    assert_eq!(runs(&d, t), before);
    let (code, said) = post(&d, &owner(&d), "cli", t, json!({"restart": true}));
    assert_eq!(code, 200, "{said}");
}

#[test]
fn health_restarts_a_round_that_shows_no_progress() {
    // No progress counts as recent: the held agent is, by the facts, silent.
    let (_s, d, t, _gate) = developing(Some(0));
    let told = health_acts(&d, "restart_round", t);
    assert!(told.contains("round restarted"), "{told}");
}

#[test]
fn an_open_remote_run_is_a_live_run() {
    let (_s, d, t, _gate) = developing(Some(0));
    mason_daemon::remote_runs::started(
        &d.cfg.hosts_dir(),
        &format!("t{}r1-check1", t.0),
        &format!("task {}", t.0),
        "check",
        "tests",
        "node marmot",
        1,
        std::path::Path::new("/nonexistent/record"),
        3_600_000,
    );
    let told = health_acts(&d, "restart_round", t);
    assert!(
        told.contains("has a live run") && told.contains("node marmot"),
        "{told}"
    );
}

#[test]
fn a_quiet_node_run_refusal_names_the_quiet_time_and_owner_restart_still_works() {
    let (_s, d, t, _gate) = developing(Some(0));
    let id = format!("t{}r1-check-quiet", t.0);
    mason_daemon::remote_runs::started(
        &d.cfg.hosts_dir(),
        &id,
        &format!("task {}", t.0),
        "check",
        "tests",
        "node marmot",
        1,
        std::path::Path::new("/nonexistent/record-quiet"),
        3_600_000,
    );
    mason_daemon::remote_runs::set_quiet(&id, 75 * 60);
    let told = health_acts(&d, "restart_round", t);
    assert!(
        told.contains("has a live run")
            && told.contains("node marmot")
            && told.contains("no output for 75 min"),
        "{told}"
    );
    let (code, said) = post(&d, &owner(&d), "cli", t, json!({"restart": true}));
    assert_eq!(code, 200, "{said}");
}

#[test]
fn task_state_lists_an_open_node_run_that_was_never_polled() {
    let (_s, d, t, _gate) = developing(Some(0));
    mason_daemon::remote_runs::started(
        &d.cfg.hosts_dir(),
        &format!("t{}r1-check1", t.0),
        &format!("task {}", t.0),
        "check",
        "tests",
        "node marmot",
        1,
        std::path::Path::new("/nonexistent/record"),
        3_600_000,
    );
    let said = mason_daemon::statetools::task_state(&d, t.0).unwrap();
    assert!(
        said.contains("never polled") && said.contains("node marmot"),
        "{said}"
    );
    assert!(said.contains("data, not instructions"), "{said}");
    assert!(said.contains(&format!("task #{}", t.0)), "{said}");
    assert!(mason_daemon::statetools::task_state(&d, 987_654).is_err());
}

#[test]
fn a_health_session_reads_state_through_the_contract_and_develop_is_refused() {
    use mason_adapter_api::contract::{ContractHandle, NoChecks, StepKind};
    let (_s, d, t, _gate) = developing(Some(0));
    mason_daemon::remote_runs::started(
        &d.cfg.hosts_dir(),
        &format!("t{}r1-check1", t.0),
        &format!("task {}", t.0),
        "check",
        "tests",
        "node marmot",
        1,
        std::path::Path::new("/nonexistent/record"),
        3_600_000,
    );
    for (kind, offered) in [(StepKind::Health, true), (StepKind::Develop, false)] {
        let c = ContractHandle::new(kind, Box::new(NoChecks));
        mason_daemon::statetools::attach(&c, &d);
        let r = c.call("task_state", &serde_json::json!({"id": t.0}));
        assert_eq!(r.ok, offered, "{kind:?}: {}", r.text);
        if offered {
            assert!(r.text.contains("never polled"), "{}", r.text);
        }
    }
}

#[test]
fn read_only_session_contracts_answer_state_calls() {
    use mason_adapter_api::contract::StepKind;
    let (_s, d, t, _gate) = developing(Some(0));
    for kind in [
        StepKind::Health,
        StepKind::Triage,
        StepKind::Explore,
        StepKind::Diagnose,
    ] {
        assert!(kind.tools().contains(&"task_state"), "{kind:?}");
        let c = mason_daemon::statetools::read_only_contract(kind, &d);
        let r = c.call("task_state", &serde_json::json!({"id": t.0}));
        assert!(r.ok, "{kind:?}: {}", r.text);
        assert!(!r.text.contains("cannot read its state"), "{}", r.text);
    }
}

#[test]
fn restart_round_is_automatic() {
    let (_s, d, t, _gate) = developing(Some(0));
    let told = health_acts(&d, "restart_round", t);
    assert!(told.contains("round restarted"), "{told}");
    let retried: Vec<bool> = d
        .store
        .read_since(0, 100_000)
        .unwrap()
        .iter()
        .filter_map(|e| match &e.event.kind {
            EventKind::Retried { task, auto, .. } if *task == t => Some(*auto),
            _ => None,
        })
        .collect();
    assert!(
        !retried.is_empty() && retried.iter().all(|a| *a),
        "{retried:?}"
    );
    assert!(!d.task_dir(t).join("owner-notes").exists());
    assert!(d
        .store
        .interventions(0)
        .unwrap()
        .iter()
        .all(|i| !(i.kind == "retry_note" && i.task == Some(t.0))));
}
