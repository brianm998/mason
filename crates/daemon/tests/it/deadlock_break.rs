// SPDX-License-Identifier: GPL-3.0-or-later

//! #2934: when every unit of a resource is held by checks that each wait for one more, the
//! youngest of those waiting requests is failed with "deadlock: retry" so the others can finish.
//! No duration is asserted (the grace is set to zero).

use crate::support;
use mason_daemon::remote::{fallback_lease_under, Grant};
use std::collections::BTreeMap;
use support::lw::*;
use support::wait_for;

fn step_lease(
    d: &std::sync::Arc<mason_daemon::daemon::Daemon>,
    task: u64,
    amounts: &[(&str, u32)],
) -> mason_daemon::sched::Lease {
    d.broker
        .acquire(
            mason_core::TaskId(task),
            &format!("#{task}"),
            mason_scheduler::Rank::new(false, 1, 0, task, task, false),
            mason_scheduler::Needs::of(amounts),
            &|| true,
            &mut |_| {},
        )
        .unwrap()
}

#[test]
fn the_youngest_self_waiting_check_is_failed_and_the_others_are_granted() {
    let w = world("window = \"20m\"\n", &[]);
    let d = w.d.clone();
    d.broker.set_limit("compile", 2).unwrap();
    d.broker.set_deadlock_grace(std::time::Duration::ZERO);
    let mut grants = vec![
        Grant::of(step_lease(&d, 1, &[("compile", 1)])),
        Grant::of(step_lease(&d, 2, &[("compile", 1)])),
    ];
    let two = BTreeMap::from([("compile".to_string(), 2)]);
    let spawn_check = |g: &Grant, label: &'static str| {
        let (d, g, two) = (d.clone(), g.clone(), two.clone());
        std::thread::spawn(move || {
            fallback_lease_under(&d, "scratch", None, &two, label, &g, &|| false)
                .map(|l| l.is_some())
        })
    };
    let older = spawn_check(&grants[0], "older check");
    wait_for("the older check to queue", 60, || {
        d.broker.snapshot()["waiting"].as_array().unwrap().len() == 1
    });
    // Not a check: a plain step waiting for a unit. It must never be failed.
    let plain = {
        let d = d.clone();
        std::thread::spawn(move || drop(step_lease(&d, 3, &[("compile", 1)])))
    };
    wait_for("the plain request to queue", 60, || {
        d.broker.snapshot()["waiting"].as_array().unwrap().len() == 2
    });
    let younger = spawn_check(&grants[1], "younger check");
    let failed = younger.join().unwrap();
    let err = failed.expect_err("the youngest is failed");
    assert!(err.contains("deadlock: retry"), "{err}");
    assert!(!older.is_finished(), "the older check still waits");
    // The failed check's caller gives its slot back; the older check is granted.
    drop(grants.pop());
    let got = older.join().unwrap();
    assert_eq!(got, Ok(true));
    plain.join().unwrap();
    wait_for("the alert to clear", 60, || {
        d.broker.deadlock_alerts().is_empty()
    });
}
