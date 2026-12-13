// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 2604: a task that keeps its session slot (a signaled CLI) starts no new session while
//! its account is held; the launch happens after the hold is released. No timing assertions.

use crate::support::*;
use mason_core::{Activity, State, WaitReason};
use mason_daemon::holds;
use serde_json::json;

fn run_case(held_by: &str) {
    let s = Scratch::new("test -f hello.txt", happy_script());
    let go = s.script.parent().unwrap().join("go");
    let first = json!([
        {"sh": format!("while [ ! -f '{}' ]; do sleep 0.05; done", go.display())},
        {"exit": 143}
    ]);
    std::fs::write(
        &s.script,
        json!({"steps": {"explore": [explore_turn()], "develop": [first, develop_turn()]}})
            .to_string(),
    )
    .unwrap();
    let d = s.start();
    let t = file_task(&d, "Parked");
    wait_for("the develop session to start", 60, || {
        d.store.launches_for_task(t.0).unwrap().len() >= 2
    });
    match held_by {
        "manual" => holds::pause(&d, "claude", "ann", None, "").unwrap(),
        _ => {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_millis() as u64;
            d.store
                .put_account_hold(mason_store::AccountHold {
                    account: "claude".into(),
                    kind: "budget".into(),
                    why: "budget reached".into(),
                    since_ms: now,
                    until_ms: None,
                    backoff_ms: 0,
                    probe_ms: 0,
                    by: "ann".into(),
                })
                .unwrap();
        }
    }
    let before = d.store.launches_for_task(t.0).unwrap().len();
    // The running session dies of a signal; its slot is kept, and the retry must still wait.
    std::fs::write(&go, "").unwrap();
    wait_for("the task to wait on the hold", 60, || {
        matches!(
            d.world().unwrap().tasks[&t].activity,
            Activity::Waiting(WaitReason::On(_))
        )
    });
    assert_eq!(
        d.store.launches_for_task(t.0).unwrap().len(),
        before,
        "a launch happened while the account was held"
    );
    assert!(holds::release(&d, "claude", "ann").unwrap());
    wait_state(&d, t, State::Landed, 120);
    assert!(d.store.launches_for_task(t.0).unwrap().len() > before);
}

#[test]
fn a_manual_hold_stops_the_relaunch_of_a_task_that_kept_its_slot() {
    run_case("manual");
}

#[test]
fn a_budget_hold_stops_the_relaunch_of_a_task_that_kept_its_slot() {
    run_case("budget");
}
