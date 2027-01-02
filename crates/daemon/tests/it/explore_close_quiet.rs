// SPDX-License-Identifier: GPL-3.0-or-later

//! Decision 4779: an explorer's close nobody needs to answer raises no `needs_you` alert.

use crate::support;
use mason_core::*;
use mason_daemon::{attention, closer, Daemon};
use serde_json::json;
use std::sync::Arc;
use support::*;

/// A task filed with `trust` whose explorer closed it, waiting on its card.
fn closed_by_explorer(trust: TrustSource) -> (Scratch, Arc<Daemon>, TaskId) {
    let close = json!([{"call": {"tool": "submit_close", "args": {
        "kind": "already_done", "evidence": "the button is there"}}}]);
    let s = Scratch::new("true", json!({"steps": {"explore": [close]}}));
    let d = s.start();
    let t = file_task_as(&d, "a button", "Please add a button", false, trust, false);
    wait_state(&d, t, State::NeedsAttention, 60);
    (s, d, t)
}

fn alerts_for(d: &Daemon, t: TaskId) -> bool {
    let key = format!("question:{}", t.0);
    attention::alerts_now(d)
        .iter()
        .any(|(k, kind, _)| *k == key && kind == "needs_you")
}

#[test]
fn an_explore_close_card_of_an_agent_filed_task_raises_no_needs_you_alert() {
    let (_s, d, t) = closed_by_explorer(TrustSource::OwnerAgent);
    assert!(!alerts_for(&d, t), "{:?}", attention::alerts_now(&d));
    // The card is still there to answer.
    let (card, _) = attention::card_of(&d, &task_of(&d, t)).expect("a card");
    assert_eq!(card.key, "explore-close");
}

#[test]
fn an_explore_close_card_of_the_owners_own_task_still_alerts() {
    let (_s, d, t) = closed_by_explorer(TrustSource::Owner);
    assert!(alerts_for(&d, t), "{:?}", attention::alerts_now(&d));
}

#[test]
fn a_quiet_explore_close_card_closes_at_its_deadline() {
    let (_s, d, t) = closed_by_explorer(TrustSource::OwnerAgent);
    let mut close = d
        .store
        .explore_close(t.0)
        .unwrap()
        .expect("a pending close");
    close.deadline_ms = 0;
    d.store.put_explore_close(&close).unwrap();
    closer::expire(&d);
    wait_state(&d, t, State::Landed, 60);
    assert_eq!(task_of(&d, t).landed, Some(LandedOutcome::ClosedNoChange));
    assert_eq!(d.store.explore_close(t.0).unwrap(), None);
}
