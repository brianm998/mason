// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 3017: a diagnosis that waits on its own owner card is not asked about again by a health
//! session. The prompt lists it as already with the owner, it alone opens no session, and a
//! `needs_owner` question that names only carded diagnoses or tasks is refused.
//!
//! Task 4260: the same for a task that waits for an approval, of a held change or of the
//! workflow edit its suite waits for.

use crate::early_owner_gate::task_at_test;
use crate::health::submit;
use crate::support;
use crate::support::*;
use mason_core::{Activity, EventKind, State, TaskId};
use mason_daemon::health;
use mason_daemon::Daemon;
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;
use support::lw::{world_full, W};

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
    let q = format!(
        "Diagnosis #{id} waits for task #{}. What should happen?",
        t.0
    );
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

const GATE: &str = "crates/testing/src/verdict.rs";

/// MASON's own project in owner mode, with a task whose change to a protected file is held for
/// approval. The test command runs until `dir` is dropped, so any other task stays in its test.
fn held() -> (W, TaskId, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let cmd = format!(
        "touch {p}/started; while [ -d {p} ] && kill -0 {owner} 2>/dev/null; do sleep 0.1; done",
        p = dir.path().display(),
        owner = std::process::id()
    );
    let w = world_full(
        "mode = \"direct\"\nwindow = \"0s\"\n",
        &|_| "[self]\nholds = \"owner\"\nreview = \"owner\"\n".to_string(),
        &[(GATE, "// the verdict\n"), ("docs/notes.md", "notes\n")],
        &cmd,
        true,
    );
    let t = w.task("edit a verdict", &[(GATE, "// a change\n")]);
    wait_for("the hold", 60, || {
        w.d.store.hold(t.0).unwrap().is_some() && task_of(&w.d, t).activity != Activity::Running
    });
    (w, t, dir)
}

/// Whether the health session's `needs_owner` question reaches the owner.
fn ask(d: &Arc<Daemon>, question: &str) -> bool {
    let pid = d.project_id_by_name("scratch").unwrap();
    let sid = d
        .store
        .add_owner_session(None, "health", "default", "health", 1)
        .unwrap();
    health::apply(
        d,
        sid,
        pid,
        &json!({"summary": "s", "needs_owner": {"question": question, "recommendation": "r"}}),
        mason_daemon::daemon::now_ms(),
    )
}

#[test]
fn a_needs_owner_question_about_a_waiting_approval_is_refused() {
    let (w, t, dir) = held();
    assert!(!ask(&w.d, &format!("Approve #{}?", t.0)));

    let now = mason_daemon::daemon::now_ms();
    let (_facts, findings) = health::report(&w.d, now);
    let key = format!("wait-owner:{}", t.0);
    assert!(findings.iter().any(|f| f.key == key), "{findings:?}");
    let p = health::prompt(&w.d, &findings, &[], now);
    let (head, rest) = p
        .split_once("# Already with the owner; do not ask about these")
        .expect("a section for what waits for the owner");
    assert!(!head.contains(&key), "{head}");
    assert!(rest.contains(&key), "{rest}");

    // A suite that waits for the owner's approval of the task's workflow edit.
    let other = task_at_test(&w, &[("docs/notes.md", "more\n")]);
    wait_for("its test", 60, || dir.path().join("started").exists());
    assert_eq!(task_of(&w.d, other).state, State::Testing);
    let q = format!("Approve the workflow edit of #{}?", other.0);
    assert!(ask(&w.d, &q), "no approval waits yet");
    w.d.emit(EventKind::WaitStarted {
        task: other,
        on: mason_daemon::place::waits_for_workflow_approval(Some(other.0)),
        class: Some("environment".into()),
    })
    .unwrap();
    assert!(!ask(&w.d, &q));
}

#[test]
fn a_question_that_also_names_an_uncarded_task_reaches_the_owner() {
    let (w, t, _dir) = held();
    assert!(ask(
        &w.d,
        &format!("Approve #{}, and should #999999 be canceled?", t.0)
    ));
}
