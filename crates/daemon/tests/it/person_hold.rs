// SPDX-License-Identifier: GPL-3.0-or-later

//! #4240: a run that is no task's, such as a person's `mason run`, is stopped for holding a
//! `test-suite` unit only when `[order] person_run_hold_max_s` is set. Time is the caller's
//! clock; nothing here asserts on elapsed time.

use mason_daemon::cpu::FakeCpu;
use mason_daemon::sched::{parse_resource_cfg, Broker, LeaseState, ResourceCfg};
use std::collections::BTreeMap;
use std::sync::Arc;

const HOUR: u64 = 60 * 60 * 1000;

fn broker(dir: &std::path::Path, cfg: &ResourceCfg) -> Arc<Broker> {
    let b = Broker::new(
        dir.join("locks"),
        dir.join("limits.kv"),
        cfg,
        10,
        FakeCpu::new(0),
        &mason_daemon::providers::default_accounts(),
    )
    .unwrap();
    b.declare("test-suite", 1);
    b.declare("compile", 1);
    b
}

fn uses(resource: &str) -> BTreeMap<String, u32> {
    BTreeMap::from([(resource.to_string(), 1)])
}

/// A person's run holding the `test-suite` unit, with a client pid.
fn person_holds(b: &Arc<Broker>) -> u64 {
    let id = b.lease_open("interactive `cargo test`", &uses("test-suite"));
    b.lease_set_pid(id, std::process::id());
    assert!(matches!(b.lease_poll(id), LeaseState::Granted { .. }));
    id
}

/// A test step of another pipeline waiting for `resource`.
fn step_waits(b: &Arc<Broker>, resource: &str) {
    let o = mason_daemon::outside::Outside {
        pipeline: "star".into(),
        steps: 1,
        priority: 1,
    };
    b.lease_open_outside("test step", &uses(resource), &o);
}

fn bounded() -> ResourceCfg {
    parse_resource_cfg("[order]\nperson_run_hold_max_s = 3600\n").unwrap()
}

#[test]
fn with_no_bound_a_person_s_run_is_never_stopped() {
    let unset = ResourceCfg::default();
    let zero = parse_resource_cfg("[order]\nperson_run_hold_max_s = 0\n").unwrap();
    for cfg in [unset, zero] {
        let dir = tempfile::tempdir().unwrap();
        let b = broker(dir.path(), &cfg);
        person_holds(&b);
        step_waits(&b, "test-suite");
        let far = mason_daemon::daemon::now_ms() + 10 * HOUR;
        assert!(b.overlong_task_runs(far).is_empty());
    }
}

#[test]
fn a_person_s_run_past_the_bound_while_a_step_waits_is_stopped() {
    let dir = tempfile::tempdir().unwrap();
    let b = broker(dir.path(), &bounded());
    let id = person_holds(&b);
    step_waits(&b, "test-suite");
    let now = mason_daemon::daemon::now_ms();
    assert!(b.overlong_task_runs(now).is_empty());
    let stops = b.overlong_task_runs(now + 2 * HOUR);
    assert_eq!(stops.len(), 1, "{stops:?}");
    assert_eq!((stops[0].id, stops[0].task), (id, None));
    assert!(stops[0].message.contains("person_run_hold_max_s"));
    assert_eq!(stops[0].waiting, ["star test step"]);
    assert_eq!(b.take_stopped(id).as_deref(), Some(&*stops[0].message));
}

#[test]
fn a_person_s_run_nothing_waits_for_is_left_alone() {
    let dir = tempfile::tempdir().unwrap();
    let b = broker(dir.path(), &bounded());
    person_holds(&b);
    // A waiter for another resource does not want the held unit.
    let other = b.lease_open("interactive `make`", &uses("compile"));
    assert!(matches!(b.lease_poll(other), LeaseState::Granted { .. }));
    step_waits(&b, "compile");
    let far = mason_daemon::daemon::now_ms() + 10 * HOUR;
    let stops = b.overlong_task_runs(far);
    // The `test-suite` holder has no waiter; the `compile` holder gave no pid to stop.
    assert!(stops.is_empty(), "{stops:?}");
}

#[test]
fn the_holders_that_are_no_task_s_are_listed() {
    let dir = tempfile::tempdir().unwrap();
    let b = broker(dir.path(), &ResourceCfg::default());
    person_holds(&b);
    let run = b.lease_open("task 7 `cargo build`", &uses("compile"));
    b.lease_set_task(run, mason_core::TaskId(7));
    assert!(matches!(b.lease_poll(run), LeaseState::Granted { .. }));
    let held = b.non_task_holds(mason_daemon::daemon::now_ms() + HOUR);
    assert_eq!(held.len(), 1, "{held:?}");
    assert_eq!(held[0].label, "interactive `cargo test`");
    assert_eq!(held[0].pid, std::process::id());
    assert_eq!(held[0].units, uses("test-suite"));
    assert!(held[0].held_ms >= HOUR);
}

#[test]
fn a_bound_that_is_not_a_whole_number_is_rejected() {
    assert_eq!(bounded().person_run_hold_max_s, 3600);
    for bad in ["-1", "1.5", "\"x\""] {
        let text = format!("[order]\nperson_run_hold_max_s = {bad}\n");
        assert!(parse_resource_cfg(&text).is_err(), "{bad}");
    }
}
