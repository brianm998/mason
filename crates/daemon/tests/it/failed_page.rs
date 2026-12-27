// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 2986: Home carries one item per failed task (`HomeView.failed`) with its pending
//! diagnosis card, or the actions the task allows, and keeps them out of `attention`. No timing
//! assertions: every state is written to the store and read back. The task named these as
//! `--lib` tests in views.rs; a daemon with a failed task needs the integration harness, so
//! they live here.

use crate::support::*;
use mason_core::*;
use mason_daemon::daemon::Daemon;
use mason_daemon::views::Ctx;
use serde_json::json;
use std::sync::Arc;

fn failed_task(title: &str) -> (Scratch, Arc<Daemon>, TaskId) {
    let s = Scratch::new(
        "false",
        json!({"steps": {"explore": [explore_turn()], "develop": [develop_turn()]}}),
    );
    // No recovery session: the script has no turn for one, so it would end without a verdict
    // and the ladder would send the task back to develop while the test reads it (task 3804).
    s.write_project("scratch", "false", "diagnose = false");
    let d = s.start();
    let t = file_task(&d, title);
    wait_state(&d, t, State::Failed, 300);
    (s, d, t)
}

fn add_card(d: &Arc<Daemon>, t: TaskId) {
    let failed_at = task_of(d, t).state_entered_at.0;
    let card = json!({
        "ask": "Retry?",
        "why": "w",
        "options": [{"label": "yes", "recommended": true}, {"label": "no"}],
        "evidence": []
    })
    .to_string();
    d.store
        .add_diagnosis_with_card(
            t.0,
            "retry",
            "{}",
            "pending",
            (failed_at + 1, failed_at),
            move |_| Some(card),
        )
        .unwrap();
}

#[test]
fn home_failed_lists_each_failed_task_with_its_card() {
    let (_s, d, t) = failed_task("Red tests");
    add_card(&d, t);
    let w = d.world().unwrap();
    let home = Ctx::new(&d, &w).home("");
    assert_eq!(home.failed.len(), 1);
    let item = &home.failed[0];
    assert_eq!(item.task.as_ref().unwrap().id, t.0);
    let card = item.card.as_ref().expect("the pending card");
    assert_eq!(card.ask, "Retry?");
    assert_eq!(card.options.len(), 2);
    assert!(!item.failure.is_empty());
}

#[test]
fn a_failed_task_without_a_card_is_listed_with_its_actions() {
    let (_s, d, t) = failed_task("Red tests, no card");
    let w = d.world().unwrap();
    let home = Ctx::new(&d, &w).home("");
    assert_eq!(home.failed.len(), 1);
    let item = &home.failed[0];
    assert_eq!(item.task.as_ref().unwrap().id, t.0);
    assert!(item.card.is_none());
    let a = &item.task.as_ref().unwrap().allowed_actions;
    assert!(a.iter().any(|x| x == "retry"), "{a:?}");
    assert!(!a.iter().any(|x| x == "answer"), "{a:?}");
}

#[test]
fn failed_tasks_stay_out_of_attention() {
    let (_s, d, t) = failed_task("Red tests, kept out");
    add_card(&d, t);
    let w = d.world().unwrap();
    let home = Ctx::new(&d, &w).home("");
    assert!(home.attention.is_empty(), "{:?}", home.attention);
    assert_eq!(home.failed.len(), 1);
}
