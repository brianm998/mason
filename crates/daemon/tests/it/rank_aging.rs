// SPDX-License-Identifier: GPL-3.0-or-later

//! #2409: how long a request has waited moves ordinary work up (`age_step_s`), and a person's
//! runs may take only `interactive_share` percent of a class while pipeline work waits for it.
//! The order is checked on answers; the only waiting is a sleep longer than the aging step, which
//! can only help the aged request.

use crate::support::*;
use mason_daemon::sched::{LeaseState, Standing, PERSON};
use serde_json::json;
use std::collections::BTreeMap;

fn uses() -> BTreeMap<String, u32> {
    BTreeMap::from([("test-suite".to_string(), 1)])
}

fn granted(d: &mason_daemon::Daemon, id: u64) -> bool {
    matches!(d.broker.lease_poll(id), LeaseState::Granted { .. })
}

#[test]
fn an_aged_normal_task_request_is_granted_before_a_later_high_one() {
    let s = Scratch::new("true", json!({"steps": {}}));
    let d = s.start();
    d.broker.set_limit("test-suite", 1).unwrap();
    d.broker.set_limit("age_step_s", 1).unwrap();
    let holder = d.broker.lease_open("mason run holder", &uses());
    assert!(granted(&d, holder));
    let standing = |priority, started_at| Standing {
        steps_remaining: 1,
        priority,
        started_at,
        ..Default::default()
    };
    let normal = d
        .broker
        .lease_open_from("normal", &uses(), Some(standing(2, 1)), None, Some("agent"))
        .id;
    // Two steps later (the sleep is only a lower bound) a high task's request arrives.
    std::thread::sleep(std::time::Duration::from_millis(2_500));
    let high = d
        .broker
        .lease_open_from("high", &uses(), Some(standing(1, 2)), None, Some("agent"))
        .id;
    d.broker.lease_close(holder);
    assert!(granted(&d, normal), "the aged request goes first");
    assert!(!granted(&d, high));
}

#[test]
fn without_aging_the_high_request_wins() {
    let s = Scratch::new("true", json!({"steps": {}}));
    let d = s.start();
    d.broker.set_limit("test-suite", 1).unwrap();
    let holder = d.broker.lease_open("mason run holder", &uses());
    assert!(granted(&d, holder));
    let standing = |priority, started_at| Standing {
        steps_remaining: 1,
        priority,
        started_at,
        ..Default::default()
    };
    let normal = d
        .broker
        .lease_open_from("normal", &uses(), Some(standing(2, 1)), None, Some("agent"))
        .id;
    let high = d
        .broker
        .lease_open_from("high", &uses(), Some(standing(1, 2)), None, Some("agent"))
        .id;
    d.broker.lease_close(holder);
    assert!(granted(&d, high));
    assert!(!granted(&d, normal));
}

#[test]
fn people_over_their_share_queue_behind_waiting_pipeline_work() {
    let s = Scratch::new("true", json!({"steps": {}}));
    let d = s.start();
    d.broker.set_limit("test-suite", 4).unwrap();
    d.broker.set_limit("interactive_share", 50).unwrap();
    // All four units are shared out here: none is kept for landing.
    d.broker.set_landing_units(0);
    // Two of the four units go to people (the share), two to pipeline work.
    let p1 = d.broker.lease_open("mason run a", &uses());
    let p2 = d.broker.lease_open("mason run b", &uses());
    let a1 = d
        .broker
        .lease_open_from("agent a", &uses(), None, None, Some("agent"))
        .id;
    let a2 = d
        .broker
        .lease_open_from("agent b", &uses(), None, None, Some("agent"))
        .id;
    for id in [p1, p2, a1, a2] {
        assert!(granted(&d, id));
    }
    // A person and a pipeline request wait; one unit is freed.
    let p3 = d
        .broker
        .lease_open_from("mason run c", &uses(), None, None, Some(PERSON))
        .id;
    let a3 = d
        .broker
        .lease_open_from("agent c", &uses(), None, None, Some("agent"))
        .id;
    assert!(!granted(&d, p3) && !granted(&d, a3));
    d.broker.lease_close(a1);
    assert!(granted(&d, a3), "the pipeline request takes the unit");
    assert!(!granted(&d, p3), "the person is over the share");
    // Nothing pipeline waits any more: the person is not capped.
    d.broker.lease_close(a2);
    assert!(granted(&d, p3));
}
