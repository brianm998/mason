// SPDX-License-Identifier: GPL-3.0-or-later

//! #2098: owner waits stop holding capacity and expire to a safe default. The clock is the
//! `now` each test passes; nothing here waits on real time.

use crate::support::*;
use mason_core::*;
use mason_daemon::attention;
use mason_daemon::owner_wait;
use mason_daemon::Daemon;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;

const H: u64 = 3_600_000;

fn ask_turn(args: Value) -> Value {
    json!([{"call": {"tool": "ask", "args": args}}])
}

fn card(ask: &str, key: &str) -> Value {
    json!({
        "ask": ask,
        "why": "The ticket does not say and nothing else in the repository settles it.",
        "options": [
            {"label": "Say hello", "recommended": true},
            {"label": "Say hi"}
        ],
        "evidence": ["the ticket only says 'greet'"],
        "key": key
    })
}

fn start(develop: Vec<Value>, project_extra: &str) -> (Scratch, Arc<Daemon>) {
    let s = Scratch::new(
        "test -f hello.txt",
        json!({"steps": {"explore": [explore_turn()], "develop": develop}}),
    );
    if !project_extra.is_empty() {
        s.write_project("scratch", "test -f hello.txt", project_extra);
    }
    let d = s.start_with(|c| {
        c.owner_names = vec!["brian".to_string()];
        c.reload_interval = Duration::from_millis(100);
    });
    (s, d)
}

fn file_it(d: &Arc<Daemon>, title: &str) -> TaskId {
    file_task_as(d, title, "Please do it.", true, TrustSource::Owner, false)
}

#[test]
fn a_task_that_needs_attention_does_not_block_admission() {
    let (_s, d) = start(
        vec![ask_turn(card("Should it greet with hello or hi?", ""))],
        "max_in_flight = 1\n",
    );
    let t = file_it(&d, "Asks");
    wait_state(&d, t, State::NeedsAttention, 60);
    let pid = task_of(&d, t).project;
    let w = d.world().unwrap();
    assert_eq!(d.in_flight_hold(&w, pid), None);
    // It still counts for the views.
    assert!(mason_daemon::inflight::counts(&w.tasks[&t]));
}

fn one_card(key: &str, ask: &str) -> (Scratch, Arc<Daemon>, TaskId) {
    let (s, d) = start(vec![ask_turn(card(ask, key))], "");
    let t = file_it(&d, "Asks");
    wait_state(&d, t, State::NeedsAttention, 90);
    (s, d, t)
}

#[test]
fn a_low_risk_card_takes_its_recommendation_after_the_window() {
    let (_s, d, a) = one_card("low-risk:greeting", "Should it greet with hello or hi?");
    let now = mason_daemon::daemon::now_ms();
    // Inside the window nothing happens.
    let (taken, reminded) = owner_wait::expire(&d, now + 23 * H);
    assert!(taken.is_empty() && reminded.is_empty(), "{taken:?}");
    let (taken, _) = owner_wait::expire(&d, now + 25 * H);
    assert_eq!(taken, vec![a.0]);
    assert_ne!(task_of(&d, a).state, State::NeedsAttention);
    let notes = std::fs::read_to_string(d.cfg.task_dir(a.0).join("decisions.txt")).unwrap();
    assert!(notes.contains("Say hello"), "{notes}");
}

#[test]
fn a_card_off_the_list_gets_one_reminder_and_stays() {
    let (_s, d, b) = one_card("greeting-owner", "Should it greet with hello or hi?");
    let now = mason_daemon::daemon::now_ms();
    let (taken, reminded) = owner_wait::expire(&d, now + 25 * H);
    assert!(taken.is_empty(), "{taken:?}");
    assert_eq!(reminded, vec![b.0]);
    assert_eq!(task_of(&d, b).state, State::NeedsAttention);
    let (taken, reminded) = owner_wait::expire(&d, now + 30 * H);
    assert!(
        taken.is_empty() && reminded.is_empty(),
        "{taken:?} {reminded:?}"
    );
    // The owner can still answer it.
    let (_, h) = attention::card_of(&d, &task_of(&d, b)).unwrap();
    attention::answer(&d, b, "1", &h, "brian").unwrap();
}

#[test]
fn a_low_risk_key_does_not_take_a_card_that_touches_a_protected_path() {
    let (_s, d, c) = one_card(
        "low-risk:skip",
        "Should the check skip the protected path crates/daemon/src/attention.rs?",
    );
    let now = mason_daemon::daemon::now_ms();
    let (taken, reminded) = owner_wait::expire(&d, now + 25 * H);
    assert!(taken.is_empty(), "{taken:?}");
    assert_eq!(reminded, vec![c.0]);
    assert_eq!(task_of(&d, c).state, State::NeedsAttention);
}

#[test]
fn the_clock_may_not_answer_what_the_guard_refuses() {
    let (_s, d) = start(
        vec![ask_turn(card(
            "Should it greet with hello or hi?",
            "low-risk:greeting",
        ))],
        "",
    );
    let t = file_it(&d, "Asks");
    wait_state(&d, t, State::NeedsAttention, 60);
    let (_, h) = attention::card_of(&d, &task_of(&d, t)).unwrap();
    // Option 2 is not the recommended one.
    assert!(attention::answer_as_expiry(&d, t, "2", &h).is_err());
    assert_eq!(task_of(&d, t).state, State::NeedsAttention);
}

#[test]
fn a_landing_attempt_held_by_a_pause_is_not_requeued_and_the_refusal_is_recorded() {
    // The restart guard that every automated actor meets still applies: a landing that waits
    // for capacity (here a pause) is not restarted, and the refusal is kept so it does not loop.
    let (_s, d) = start(vec![develop_turn()], "");
    attention::pause(&d, "", "landing", "brian", 3600).unwrap();
    let u = file_it(&d, "Waits to land");
    wait_state(&d, u, State::Landing, 120);
    // The pause shows as the landing's wait only after the state changes; the guard reads it.
    wait_for("the pause to show as the landing's wait", 120, || {
        matches!(&task_of(&d, u).activity,
            Activity::Waiting(WaitReason::On(s)) if s.starts_with("paused by"))
    });
    let entered = task_of(&d, u).state_entered_at.0;
    // Too soon: nothing is tried, nothing is recorded.
    assert!(owner_wait::requeue_orphans(&d, entered + 5 * 60_000).is_empty());
    assert!(d
        .store
        .health_since(&["land_requeue"], 0)
        .unwrap()
        .is_empty());
    assert!(owner_wait::requeue_orphans(&d, entered + 40 * 60_000).is_empty());
    let rows = d.store.health_since(&["land_requeue"], 0).unwrap();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert!(rows[0].detail.contains("waiting for capacity"), "{rows:?}");
    assert_eq!(task_of(&d, u).state, State::Landing);
}

#[test]
fn health_does_not_raise_a_finding_about_a_task_with_an_open_card() {
    let (_s, d) = start(vec![develop_turn()], "");
    let t = file_it(&d, "Plain");
    wait_state(&d, t, State::Landed, 120);
    // No card is open on a landed task.
    assert!(!mason_daemon::health::has_open_card(
        &d,
        &format!("stuck:task:{}", t.0)
    ));
    assert!(!mason_daemon::health::has_open_card(&d, "base:red"));
}
