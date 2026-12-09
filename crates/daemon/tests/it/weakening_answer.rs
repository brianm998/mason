// SPDX-License-Identifier: GPL-3.0-or-later

//! An owner's "Waive" on a `weakening` card asks for the waiver of the branch's diff; any other
//! label, or another identity, records nothing and the answer stays text (s2207).

use crate::support;
use mason_core::*;
use mason_daemon::attention;
use mason_daemon::Daemon;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;
use support::*;

fn weakening_card() -> Value {
    json!([{"call": {"tool": "ask", "args": {
        "ask": "Should the weakening of this check be waived for this diff?",
        "why": "The task itself calls for removing the check, so only the owner can accept it.",
        "options": [
            {"label": "Waive", "recommended": true},
            {"label": "Restore the check"}
        ],
        "evidence": ["the diff sets keep_on_skip"],
        "key": "weakening"
    }}}])
}

fn waiting() -> (Scratch, Arc<Daemon>, TaskId, String) {
    waiting_with(weakening_card())
}

fn waiting_with(card: Value) -> (Scratch, Arc<Daemon>, TaskId, String) {
    let s = Scratch::new(
        "test -f hello.txt",
        json!({"steps": {"explore": [explore_turn()], "develop": [card, develop_turn()]}}),
    );
    let d = s.start_with(|c| {
        c.owner_names = vec!["brian".to_string()];
        c.reload_interval = Duration::from_millis(100);
    });
    let t = file_task_as(
        &d,
        "Weakens",
        "Please do it.",
        true,
        TrustSource::Owner,
        false,
    );
    wait_state(&d, t, State::NeedsAttention, 60);
    let (c, h) = attention::card_of(&d, &task_of(&d, t)).expect("an open question");
    assert_eq!(c.key, "weakening");
    (s, d, t, h)
}

#[test]
fn owner_waive_answer_records_the_waiver() {
    // The branch here has no finding, so no hold can be made: the answer is still stored and
    // the refusal to waive nothing is only logged.
    let (_s, d, t, h) = waiting();
    let said = attention::answer(&d, t, "1", &h, "brian").unwrap();
    assert!(said.ends_with("Waive"), "{said}");
    assert!(d.store.hold(t.0).unwrap().is_none());
}

#[test]
fn non_owner_waive_answer_records_nothing() {
    let (_s, d, t, h) = waiting();
    let (code, _) = attention::answer(&d, t, "1", &h, "mallory").unwrap_err();
    assert_eq!(code, 403);
    assert!(d.store.hold(t.0).unwrap().is_none());
}

#[test]
fn non_waive_answer_is_text_only() {
    let (_s, d, t, h) = waiting();
    let said = attention::answer(&d, t, "2", &h, "brian").unwrap();
    assert!(said.ends_with("Restore the check"), "{said}");
    assert!(d.store.hold(t.0).unwrap().is_none());
}

fn explained_card() -> Value {
    json!([{"call": {"tool": "ask", "args": {
        "ask": "Should the weakening of this check be waived for this diff?",
        "why": "The task itself calls for removing the check.",
        "options": [
            {"label": "Waive: keep_on_skip still runs fmt and clippy", "recommended": true},
            {"label": "Do not waive; drop the change"}
        ],
        "evidence": ["the diff sets keep_on_skip"],
        "key": "weakening"
    }}}])
}

fn failed_alerts(d: &Arc<Daemon>) -> usize {
    d.landing()
        .attention()
        .iter()
        .filter(|(k, kind, _)| k.contains("weakening-waiver-") && kind == "weakening")
        .count()
}

#[test]
fn explained_waive_label_is_taken_as_the_waiver_and_a_failure_is_raised() {
    // No finding on this branch, so the waiver cannot be recorded: the owner is told.
    let (_s, d, t, h) = waiting_with(explained_card());
    attention::answer(&d, t, "1", &h, "brian").unwrap();
    assert_eq!(failed_alerts(&d), 1);
}

#[test]
fn do_not_waive_label_asks_for_no_waiver() {
    let (_s, d, t, h) = waiting_with(explained_card());
    attention::answer(&d, t, "2", &h, "brian").unwrap();
    assert_eq!(failed_alerts(&d), 0);
    assert!(d.store.hold(t.0).unwrap().is_none());
}
