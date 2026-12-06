// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]
// Unix-only: process groups and signals.

//! #1955: a task's `mason run` that holds `compile` while a test step waits is stopped once it
//! is past `task_run_hold_max_s`; the test step is then granted. Time is the caller's clock.

use crate::support;
use mason_core::TaskId;
use mason_daemon::sched::{LeaseState, Standing};
use mason_scheduler::{Needs, Rank};
use serde_json::json;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use support::*;

fn compile() -> std::collections::BTreeMap<String, u32> {
    [("compile".to_string(), 1)].into()
}

#[test]
fn a_task_run_held_past_the_limit_while_a_test_waits_is_stopped_and_the_test_is_granted() {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project("scratch", "true", "");
    let d = s.start();
    // `sh` stands for the `mason run --exclusive -- sleep` client, its `sleep` for the command.
    let mut client = Command::new("sh")
        .args(["-c", "sleep 300 & wait"])
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let opened = d.broker.lease_open_from(
        "task 1757 `sleep 300`",
        &[("exclusive".to_string(), 1)].into(),
        Some(Standing {
            steps_remaining: 3,
            priority: 1,
            started_at: 1,
        }),
        None,
        Some("task"),
    );
    // The exclusive request was bounded to one compile unit.
    assert!(opened.converted.as_deref().unwrap().contains("compile=1"));
    let id = opened.id;
    d.broker.lease_set_task(id, TaskId(1757));
    d.broker.lease_set_pid(id, client.id());
    assert!(matches!(
        d.broker.lease_poll(id),
        LeaseState::Granted {
            exclusive: false,
            ..
        }
    ));
    // A test step wants the same unit.
    let granted = Arc::new(AtomicBool::new(false));
    let (b, g) = (d.broker.clone(), granted.clone());
    let step = std::thread::spawn(move || {
        let lease = b.acquire(
            TaskId(1765),
            "#1765 test",
            Rank::new(false, 2, 1, 5, 99, false),
            Needs::of(&[("compile", 1)]),
            &|| true,
            &mut |_| {},
        );
        g.store(lease.is_ok(), Ordering::SeqCst);
    });
    wait_for("the test step to queue", 30, || {
        d.broker
            .compilation()
            .pending
            .iter()
            .any(|p| p.label.contains("1765"))
    });
    // Nothing is stopped at the start; 31 minutes later on the fake clock it is.
    let now = mason_daemon::daemon::now_ms();
    assert!(mason_daemon::jobs::stop_overlong_runs(&d, now).is_empty());
    let stops = mason_daemon::jobs::stop_overlong_runs(&d, now + 31 * 60_000);
    assert_eq!(stops.len(), 1, "{stops:?}");
    assert!(stops[0]
        .message
        .starts_with("stopped after 31 min: test steps were waiting"));
    assert!(stops[0].message.contains("put the long run in a check"));
    assert!(stops[0].waiting.iter().any(|w| w.contains("1765")));
    wait_for("the run's units to be freed", 60, || {
        !d.broker.lease_holds(id)
    });
    wait_for("the test step to be granted", 60, || {
        granted.load(Ordering::SeqCst)
    });
    step.join().unwrap();
    let _ = client.wait();
}
