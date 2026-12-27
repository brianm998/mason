// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 3017: a diagnosis that waits on its own owner card is not asked about again by a health
//! session. The prompt lists it as already with the owner, it alone opens no session, and a
//! `needs_owner` question that names only carded diagnoses or tasks is refused.

use crate::health::submit;
use crate::support::*;
use mason_core::{State, TaskId};
use mason_daemon::health;
use mason_daemon::Daemon;
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;

const DAY: u64 = 86_400_000;

/// A world with MASON's own project, a failed task and a pending diagnosis with a card.
/// Returns the diagnosis id too.
fn carded() -> (Scratch, Arc<Daemon>, TaskId, u64) {
    let s = Scratch::new(
        "false",
        json!({"steps": {"explore": [explore_turn()], "develop": [develop_turn()],
            "health": [submit(json!({"summary": "x", "false_alarm": {"finding": "k", "why": "w"}}))]}}),
    );
    s.write_project(
        "scratch",
        "false",
        "auto_retry = false\ndiagnose = false\n[self]\nholds = \"review\"\nmax_open = 50\n\
         per_week = 50\nmax_steps = 500\n",
    );
    // No background pass may move the failed task: it must still be Failed at the health tick.
    let d = s.start_with(|c| c.auto_retry_tick = Duration::from_secs(3600));
    let t = file_task(&d, "Red tests");
    wait_state(&d, t, State::Failed, 300);
    let failed_at = task_of(&d, t).state_entered_at.0;
    let card = json!({
        "ask": "Retry?", "why": "w",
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
    (s, d, t, id)
}

fn later(d: &Arc<Daemon>) -> u64 {
    mason_daemon::daemon::now_ms() + 30 * DAY + d.cfg.health.limits.pending_diagnosis_ms
}

#[test]
fn the_health_prompt_lists_a_pending_diagnosis_as_already_with_the_owner() {
    let (_s, d, _t, id) = carded();
    let now = later(&d);
    let (_facts, findings) = health::report(&d, now);
    let f = findings
        .iter()
        .find(|f| f.key == "failures:pending-diagnosis")
        .expect("the finding exists");
    let p = health::prompt(&d, &findings, std::slice::from_ref(f), now);
    let (head, rest) = p
        .split_once("# Already with the owner; do not ask about these")
        .expect("a section for owner-carded findings");
    assert!(!head.contains("failures:pending-diagnosis"), "{head}");
    assert!(
        rest.contains("failures:pending-diagnosis") && rest.contains(&format!("diagnosis #{id}")),
        "{rest}"
    );
    assert!(!rest.contains("it asks"), "{rest}");
}

#[test]
fn pending_diagnosis_alone_opens_no_health_session() {
    let (_s, d, t, _id) = carded();
    let now = later(&d);
    // Health reads a pending diagnosis only while its task is failed.
    assert_eq!(task_of(&d, t).state, State::Failed);
    let tick = health::tick(&d, now);
    assert!(
        tick.findings
            .iter()
            .any(|f| f.key == "failures:pending-diagnosis"),
        "{:?}",
        tick.findings
    );
    assert!(
        !tick.fresh.iter().any(|k| k == "failures:pending-diagnosis"),
        "{:?}",
        tick.fresh
    );
}

#[test]
fn a_needs_owner_question_about_a_carded_diagnosis_is_refused() {
    let (_s, d, t, id) = carded();
    let pid = d.project_id_by_name("scratch").unwrap();
    let sid = d
        .store
        .add_owner_session(None, "health", "default", "health", 1)
        .unwrap();
    let q = format!("Diagnosis #{id} waits for task #{}. What should happen?", t.0);
    let asked = health::apply(
        &d,
        sid,
        pid,
        &json!({"summary": "s", "needs_owner": {"question": q, "recommendation": "r"}}),
        mason_daemon::daemon::now_ms(),
    );
    assert!(!asked, "a question about a carded diagnosis is refused");
    let said: String = d
        .store
        .owner_messages(sid, 0)
        .unwrap()
        .into_iter()
        .map(|m| m.text)
        .collect();
    assert!(said.contains("needs_owner refused"), "{said}");

    // A question about something else still reaches the owner.
    let other = health::apply(
        &d,
        sid,
        pid,
        &json!({"summary": "s", "needs_owner": {"question": "Cancel #999999?", "recommendation": "r"}}),
        mason_daemon::daemon::now_ms(),
    );
    assert!(other);
}
