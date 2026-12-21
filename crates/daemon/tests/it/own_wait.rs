// SPDX-License-Identifier: GPL-3.0-or-later

//! An agent that waits on its own queued `mason run` (decision 1485): it is neither alerted nor
//! stopped, another task takes its session, and it takes a session back before it continues.
//! A quiet agent with no command is still alerted and stopped (`idle`).

use crate::support;
use mason_core::{State, TaskId};
use mason_daemon::attention::alerts_now;
use mason_daemon::daemon::Daemon;
use mason_daemon::sched::LeaseState;
use mason_resources::{Held, Locks, Take};
use serde_json::json;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;
use support::*;

fn one(name: &str) -> BTreeMap<String, u32> {
    BTreeMap::from([(name.to_string(), 1)])
}

/// Wait for lease `id`, then take its kernel locks as `mason run` does: a granted request
/// that never locks is reaped.
fn take(d: &Arc<Daemon>, id: u64) -> Held {
    let mut got = None;
    wait_for("a lease to be granted", 30, || {
        got = match d.broker.lease_poll(id) {
            LeaseState::Granted {
                classes,
                exclusive,
                capacity,
                locks_dir,
            } => Some((Take { classes, exclusive }, capacity, locks_dir)),
            _ => None,
        };
        got.is_some()
    });
    let (take, capacity, dir) = got.unwrap();
    Locks::new(dir)
        .unwrap()
        .take(id, "test", 0, &take, &capacity)
        .unwrap_or_else(|e| panic!("{e}"))
}

fn silent(d: &Arc<Daemon>, t: TaskId) -> bool {
    alerts_now(d).into_iter().any(|(k, _, text)| {
        k.starts_with("silent:")
            && text.contains(&format!("Task #{}", t.0))
            && text.contains("`develop`")
    })
}

#[test]
fn an_agent_waiting_on_its_queued_command_frees_its_session_and_is_left_alone() {
    let s = Scratch::new("true", json!({}));
    s.write_project(
        "scratch",
        "true",
        "agent_idle_alert_s = 2\nagent_idle_stop_s = 6",
    );
    let go = s.root.path().join("go");
    let quiet = s.root.path().join("quiet");
    // The first task's agent says it will go on when its command reports, and goes quiet.
    let wait = format!(
        "[ \"$MASON_TASK\" != 0 ] || {{ touch {q}; while [ ! -f {g} ] && kill -0 {owner} 2>/dev/null; do sleep 0.1; done; }}",
        q = quiet.display(),
        g = go.display(), owner = std::process::id()
    );
    let script = json!({"steps": {"explore": [explore_turn()], "develop": [[
        {"say": "I will continue when the build reports"},
        {"sh": wait},
        {"sh": TASK_SCRIPT_COMMIT},
        {"call": {"tool": "submit_change", "args": {"summary": "ok", "head": "$HEAD"}}}
    ]]}});
    std::fs::write(&s.script, script.to_string()).unwrap();
    let d = s.start_with(|c| c.agent_run_park_after = Duration::from_millis(200));
    d.broker.set_limit("llm:claude", 1).unwrap();
    let holder = d.broker.lease_open("holder", &one("widget"));
    let held = take(&d, holder);

    let first = file_task(&d, "Waits for its build");
    assert_eq!(first.0, 0, "the script waits in task 0");
    wait_for("the agent to go quiet", 90, || quiet.exists());
    // What `mason run --needs widget` does for the task.
    let run = d.broker.lease_open_from(
        "task 0 `cargo build`",
        &one("widget"),
        d.lease_standing(first),
        None,
        Some("task"),
    );
    d.broker.lease_set_task(run.id, first);
    wait_for("the session to be given back", 60, || {
        !d.broker.llm_held_by(first) && d.own_command_wait(first).is_some()
    });
    let (resource, text) = d.own_command_wait(first).unwrap();
    assert!(resource.starts_with("widget"), "{resource}");
    assert!(
        text.contains("`cargo build`") && text.contains("1st in line for widget"),
        "{text}"
    );

    // The only session goes to another task, which lands meanwhile.
    let second = file_task(&d, "Runs meanwhile");
    wait_state(&d, second, State::Landed, 120);
    // Well past both limits: no alert, no stop.
    // The agent has been quiet longer than the stop limit, and nothing was said all that time.
    let quiet_since = std::fs::metadata(&quiet).unwrap().modified().unwrap();
    wait_for("the agent to be quiet past the stop limit", 120, || {
        assert!(!silent(&d, first), "{:?}", alerts_now(&d));
        quiet_since.elapsed().unwrap_or_default() > Duration::from_secs(9)
    });
    assert!(!silent(&d, first), "{:?}", alerts_now(&d));
    assert!(d
        .store
        .host_losses_since(0)
        .unwrap()
        .iter()
        .all(|l| !(l.step == "develop" && l.detail.contains("silence"))));

    // The command gets its slot and ends while another holds the only session.
    let blocker = d.broker.lease_open("blocker", &one("llm:claude"));
    let blocking = take(&d, blocker);
    drop(held);
    d.broker.lease_close(holder);
    let running = take(&d, run.id);
    drop(running);
    d.broker.lease_close(run.id);
    assert!(d.resume_after_run(first), "it has a session to get back");
    assert!(!d.agent_may_continue(first), "none is free");
    drop(blocking);
    d.broker.lease_close(blocker);
    wait_for("the agent to hold a session again", 60, || {
        d.agent_may_continue(first) && d.broker.llm_held_by(first)
    });
    std::fs::write(&go, "").unwrap();
    wait_state(&d, first, State::Landed, 120);
    assert!(d.own_command_wait(first).is_none());
}
