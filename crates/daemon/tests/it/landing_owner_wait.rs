// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 3717: a landing held for the owner's approval of a gated diff carries the approval it
//! needs into the health facts. Nothing here asserts a duration.

use crate::support::*;
use mason_core::*;
use mason_daemon::{attention, health};
use serde_json::json;

#[test]
fn a_held_landing_carries_its_approval_into_the_health_facts() {
    let s = Scratch::new(
        "test -f hello.txt",
        json!({"steps": {"explore": [explore_turn()], "develop": [develop_turn()]}}),
    );
    let d = s.start_with(|c| c.owner_names = vec!["brian".to_string()]);
    // A paused landing stays in the land step, queued to land, with no batch.
    attention::pause(&d, "", "landing", "brian", 3600).unwrap();
    let t = file_task_as(&d, "Held", "Please do it.", true, TrustSource::Owner, false);
    wait_state(&d, t, State::Landing, 120);
    wait_for("the pause to show as the landing's wait", 120, || {
        matches!(&task_of(&d, t).activity,
            Activity::Waiting(WaitReason::On(s)) if s.starts_with("paused by"))
    });
    let fact = || {
        let facts = health::gather(&d, mason_daemon::daemon::now_ms());
        facts.tasks.into_iter().find(|f| f.id == t.0).unwrap()
    };
    assert_eq!(fact().hold_on, None);

    d.store
        .put_hold(t.0, "303921c98a0f", "hash", "a trust file", 1)
        .unwrap();
    let f = fact();
    assert_eq!(f.hold_on.as_deref(), Some("303921c98a: a trust file"));
    assert!(f.held && f.queued_to_land, "{f:?}");

    d.store.approve_hold(t.0, "brian", 2).unwrap();
    let f = fact();
    assert_eq!(f.hold_on, None);
    assert!(!f.held);
}
