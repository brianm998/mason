// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 2103: two alerts stay quiet while the pipeline is already acting. A failed task whose
//! recovery has a diagnosis running raises no `failed:<id>` alert until a card or a hand-off
//! exists (the alert then links the card); a `circling:<id>` alert is informational while a
//! repeat session runs or has run, and `needs_you` once it handed off. No timing assertions:
//! every state is written to the store and read back.

use crate::support;
use mason_core::*;
use mason_daemon::attention::alerts_now;
use mason_daemon::daemon::Daemon;
use serde_json::json;
use std::sync::Arc;
use support::*;

type D = Arc<Daemon>;

fn alert(d: &D, key: String) -> Option<(String, String, String)> {
    alerts_now(d).into_iter().find(|a| a.0 == key)
}

fn failed_task(title: &str) -> (Scratch, D, TaskId) {
    let s = Scratch::new(
        "false",
        json!({"steps": {"explore": [explore_turn()], "develop": [develop_turn()]}}),
    );
    let d = s.start();
    let t = file_task(&d, title);
    wait_state(&d, t, State::Failed, 300);
    // The state shows before the daemon writes its own recovery row for the failure; a test's
    // rows must come after it, or it is the last word and the alert is not held.
    let failed_at = task_of(&d, t).state_entered_at.0;
    wait_for("the daemon's own look at the failure", 60, || {
        let rows = d.store.recoveries(Some(t.0)).unwrap();
        rows.iter().any(|r| r.failed_at == failed_at)
    });
    (s, d, t)
}

#[test]
fn a_failure_with_a_diagnosis_running_waits_for_its_card() {
    let (_s, d, t) = failed_task("Red tests, diagnosed");
    let key = format!("failed:{}", t.0);
    let failed_at = task_of(&d, t).state_entered_at.0;

    // A session is looking at it and a cause diagnosis holds it: nothing for the owner yet.
    d.store
        .add_recovery(
            t.0,
            "step_failed",
            "session",
            "a session looks",
            failed_at,
            1,
        )
        .unwrap();
    d.store.add_diagnosis_wait(t.0, 99, 1, 1, None).unwrap();
    assert!(alert(&d, key.clone()).is_none(), "held while it is handled");

    // The card exists: the alert comes and names it.
    let card = json!({
        "ask": "Retry?",
        "why": "w",
        "options": [{"label": "yes", "recommended": true}, {"label": "no"}],
        "evidence": []
    })
    .to_string();
    let id = d
        .store
        .add_diagnosis_with_card(
            t.0,
            "retry",
            "{}",
            "pending",
            (failed_at + 1, failed_at),
            move |_| Some(card),
        )
        .unwrap();
    let got = alert(&d, key).expect("raised once a card exists");
    assert_eq!(got.1, "failed");
    assert!(
        got.2.contains(&format!("diagnosis #{id}")),
        "the card is linked: {}",
        got.2
    );
}

#[test]
fn a_hand_off_raises_the_failed_alert_again() {
    let (_s, d, t) = failed_task("Red tests, handed off");
    let key = format!("failed:{}", t.0);
    let failed_at = task_of(&d, t).state_entered_at.0;
    d.store
        .add_recovery(
            t.0,
            "step_failed",
            "session",
            "a session looks",
            failed_at,
            1,
        )
        .unwrap();
    d.store.add_diagnosis_wait(t.0, 99, 1, 1, None).unwrap();
    assert!(alert(&d, key.clone()).is_none());
    d.store
        .add_recovery(
            t.0,
            "step_failed",
            "handoff",
            "nothing to try",
            failed_at,
            2,
        )
        .unwrap();
    assert!(alert(&d, key).is_some());
}

fn developing(title: &str) -> (Scratch, D, TaskId) {
    let slow = json!([{"sh": "sleep 120"}]);
    let s = Scratch::new(
        "true",
        json!({"steps": {"explore": [explore_turn()], "develop": [slow]}}),
    );
    let d = s.start();
    let t = file_task(&d, title);
    wait_state(&d, t, State::Developing, 30);
    for i in 0..3 {
        d.store
            .put_check_run(t.0, 1, 1_000 + i, false, &["test\ta::one".to_string()])
            .unwrap();
    }
    (s, d, t)
}

#[test]
fn circling_is_informational_while_a_repeat_session_ran_and_needs_you_after_a_hand_off() {
    let (_s, d, t) = developing("Goes round");
    let key = format!("circling:{}", t.0);
    assert_eq!(alert(&d, key.clone()).unwrap().1, "needs_you", "no session");

    let args = json!({"kind": "repeat", "tests": ["test\ta::one"]}).to_string();
    d.store
        .add_diagnosis(t.0, "repeat", &args, "noted", 1, 0)
        .unwrap();
    assert_eq!(alert(&d, key.clone()).unwrap().1, "notice", "a session ran");

    let at = task_of(&d, t).state_entered_at.0;
    d.store
        .add_recovery(t.0, "repeat", "handoff", "the check is at fault", at, 2)
        .unwrap();
    assert_eq!(alert(&d, key).unwrap().1, "needs_you", "handed off");
}
