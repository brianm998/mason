// SPDX-License-Identifier: GPL-3.0-or-later

//! A step waiting for a test-suite slot beside its own lease (a base check) is not a silent
//! host (#4106). The wait is only in the task's log, not in the broker's snapshot.
//!
//! Nor is one whose agent's own `mason run` waits (#4258): that wait is the broker's alone.

use crate::health::{submit, world};
use mason_core::TaskId;
use mason_daemon::sched::LeaseState;
use mason_daemon::{health, Daemon};
use mason_resources::{Held, Locks, Take};
use serde_json::json;
use std::collections::BTreeMap;
use std::sync::Arc;

const MIN: u64 = 60_000;

#[test]
fn a_base_check_slot_wait_is_not_a_silent_host() {
    let (_s, d, t, _g) = world(submit(json!({
        "summary": "quiet", "false_alarm": {"finding": "stuck:host", "why": "x"}
    })));
    crate::support::wait_for("the task has no open wait", 60, || {
        !d.world().unwrap().waits.contains_key(&t)
    });
    let host = format!("stuck:host:{}", t.0);
    let keys = |at: u64| -> Vec<String> {
        health::report(&d, at)
            .1
            .into_iter()
            .map(|f| f.key)
            .collect()
    };
    // The control: the same silent step with no wait.
    let now = mason_daemon::daemon::now_ms() + 58 * MIN;
    assert!(keys(now).contains(&host), "{:?}", keys(now));
    d.emit(mason_core::EventKind::WaitStarted {
        task: t,
        on: "base check: Waiting for test-suite slot: 4th in line".into(),
        class: Some("test-suite".into()),
    })
    .unwrap();
    let since = d.world().unwrap().waits[&t].since.0;
    let found = keys(since + 58 * MIN);
    assert!(!found.contains(&host), "{found:?}");
    assert!(!found.contains(&format!("stuck:task:{}", t.0)), "{found:?}");
    let found = keys(since + 121 * MIN);
    assert!(!found.contains(&host), "{found:?}");
    assert!(found.contains(&format!("stuck:wait:{}", t.0)), "{found:?}");
}

/// Queue a `mason run` of `t` for a test-suite slot, every one of them held. Returns the holder,
/// the run and the holder's kernel locks.
pub(crate) fn queued_run(d: &Arc<Daemon>, t: TaskId) -> (u64, u64, Held) {
    let units = d.broker.limit("test-suite").unwrap_or(1);
    let holder = d.broker.lease_open(
        "holder",
        &BTreeMap::from([("test-suite".to_string(), units)]),
    );
    // Take the kernel locks, as the client does. A grant with no lock and no pid is reaped
    // after 5 s, and the run would have its slot.
    let mut held = None;
    crate::support::wait_for("the holder to lock its slots", 60, || {
        let LeaseState::Granted {
            classes,
            exclusive,
            capacity,
            locks_dir,
        } = d.broker.lease_poll(holder)
        else {
            return false;
        };
        // Busy while a pass of the daemon's is probing the same files.
        held = Locks::new(locks_dir)
            .unwrap()
            .take(holder, "holder", 0, &Take { classes, exclusive }, &capacity)
            .ok();
        held.is_some()
    });
    let run = d.broker.lease_open(
        &format!("task {} cargo test", t.0),
        &BTreeMap::from([("test-suite".to_string(), 1)]),
    );
    d.broker.lease_set_task(run, t);
    // A pass, which publishes the waits.
    assert!(d.broker.task_runs(t).iter().any(|r| !r.held));
    (holder, run, held.expect("waited for"))
}

#[test]
fn an_agents_queued_mason_run_is_not_a_silent_host() {
    let (_s, d, t, _g) = world(submit(json!({
        "summary": "quiet", "false_alarm": {"finding": "stuck:host", "why": "x"}
    })));
    crate::support::wait_for("the task has no open wait", 60, || {
        !d.world().unwrap().waits.contains_key(&t)
    });
    let host = format!("stuck:host:{}", t.0);
    let stuck = format!("stuck:task:{}", t.0);
    let keys = || -> Vec<String> {
        health::report(&d, mason_daemon::daemon::now_ms() + 58 * MIN)
            .1
            .into_iter()
            .map(|f| f.key)
            .collect()
    };
    let (holder, run, held) = queued_run(&d, t);
    let found = keys();
    assert!(
        !found.contains(&host) && !found.contains(&stuck),
        "{found:?}"
    );
    // The control: the same run with its slot, and as silent.
    d.broker.lease_close(holder);
    drop(held);
    crate::support::wait_for("the run to have its slot", 60, || {
        d.broker.task_runs(t).iter().all(|r| r.held)
    });
    let found = keys();
    assert!(found.contains(&host), "{found:?}");
    d.broker.lease_close(run);
}
