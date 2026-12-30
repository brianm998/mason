// SPDX-License-Identifier: GPL-3.0-or-later

//! #3129: new work waits while tasks wait downstream for landing or a runner; an urgent task
//! bypasses the gate; `GET /resources` says why. Landing tasks stand in for the backlog, so
//! nothing here waits on real time.

use crate::support::*;
use mason_core::*;
use mason_daemon::Daemon;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;

fn world(extra: &str) -> (Scratch, Arc<Daemon>) {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project("scratch", "true", extra);
    let d = s.start_with(|c| c.reload_interval = Duration::from_secs(3600));
    (s, d)
}

fn file(d: &Arc<Daemon>, pid: ProjectId, n: u64, priority: Priority) -> TaskId {
    d.emit(EventKind::TaskFiled {
        project: pid,
        title: format!("task {n}"),
        body: String::new(),
        priority,
        trust: TrustSource::Owner,
        explored: false,
        proposed: false,
        blockers: vec![],
        not_before: None,
    })
    .unwrap();
    *d.world()
        .unwrap()
        .tasks
        .values()
        .find(|t| t.title == format!("task {n}"))
        .map(|t| &t.id)
        .unwrap()
}

fn landing(d: &Arc<Daemon>, t: TaskId) {
    let entry = Entry {
        def: mason_definition::builtin::builtin().hash.clone(),
        step: "land".into(),
        state: State::Landing,
        route: Route::Explore,
    };
    if d.world().unwrap().tasks[&t].state == State::Queued {
        let _ = d.emit(EventKind::Admitted {
            task: t,
            entry: Some(entry),
        });
    } else {
        let _ = d.emit(EventKind::StepSucceeded {
            task: t,
            next: Some(Next {
                step: "land".into(),
                state: State::Landing,
            }),
        });
    }
}

fn serve(d: &Arc<Daemon>) -> u16 {
    let d2 = d.clone();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let _ = rt.block_on(mason_daemon::http::serve(d2));
    });
    let info = d.cfg.info_path();
    let mut port = 0;
    wait_for("the socket to be served", 20, || {
        std::fs::read_to_string(&info)
            .ok()
            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
            .and_then(|v| v["port"].as_u64())
            .map(|p| port = p as u16)
            .is_some()
    });
    remember_secret(port, d);
    port
}

const GATE: &str = "[flow]\nmax_waiting_downstream = 1\n";

#[test]
fn new_work_waits_while_downstream_is_backed_up() {
    let (_s, d) = world(GATE);
    let pid = *d.projects().keys().next().unwrap();
    let b = file(&d, pid, 2, Priority::Normal);
    let w = d.world().unwrap();
    assert_eq!(d.flow_hold(&w, &w.tasks[&b]), None);
    let a = file(&d, pid, 1, Priority::Normal);
    landing(&d, a);
    let w = d.world().unwrap();
    let why = d.flow_hold(&w, &w.tasks[&b]).expect("held");
    assert!(why.contains("1 task(s) wait"), "{why}");
}

#[test]
fn an_urgent_task_bypasses_the_flow_gate() {
    let (_s, d) = world(GATE);
    let pid = *d.projects().keys().next().unwrap();
    let a = file(&d, pid, 1, Priority::Normal);
    landing(&d, a);
    let n = file(&d, pid, 2, Priority::Normal);
    let u = file(&d, pid, 3, Priority::Urgent);
    let w = d.world().unwrap();
    assert!(d.flow_hold(&w, &w.tasks[&n]).is_some());
    assert_eq!(d.flow_hold(&w, &w.tasks[&u]), None);
}

#[test]
fn the_flow_gate_reason_is_shown_in_resources() {
    let (_s, d) = world(GATE);
    // Nothing is claimed and the landing job waits: otherwise the daemon's own background work
    // moves the task on while the test reads it.
    mason_daemon::attention::pause(&d, "", "all", "test", 3600).unwrap();
    let pid = *d.projects().keys().next().unwrap();
    let a = file(&d, pid, 1, Priority::Normal);
    landing(&d, a);
    // `landing` ignores a refused event, so say here if the task did not get there.
    assert_eq!(d.world().unwrap().tasks[&a].state, State::Landing);
    // One snapshot, read in-process: the gate's facts and reason at the same instant.
    let w = d.world().unwrap();
    let row = d.flow_view(&w).remove(0);
    assert_eq!(row["project"], "scratch");
    assert_eq!(row["waiting"], 1);
    assert!(
        row["held"]
            .as_str()
            .is_some_and(|s| s.contains("flow limit 1")),
        "{row}"
    );
    // Over HTTP, only what comes from the config: the row and its shape.
    let port = serve(&d);
    let v: Value = serde_json::from_str(&http_get(port, "/resources")).unwrap();
    let f = &v["flow"][0];
    assert_eq!(f["project"], "scratch");
    assert_eq!(f["max_waiting_downstream"], 1);
    assert!(f.get("held").is_some(), "{f}");
}
