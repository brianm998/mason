// SPDX-License-Identifier: GPL-3.0-or-later

//! Blame is proved before a task goes back (#2100): a red the impact map points at several
//! tasks is run on those tasks alone and only the ones a run proves red go back; a red the
//! ladder cannot pin is put to a light LLM session (scripted here), which may name one task.
//! The wait for that session's slot ends when the batch's hunt does (#4267).
//! Nothing here asserts a duration.

use crate::landing_abandon::abandon;
use crate::support;
use mason_core::TaskId;
use mason_scheduler::{Needs, Rank};
use serde_json::{json, Value};
use support::lw::*;
use std::time::Duration;
use support::*;

#[test]
fn a_red_batch_with_one_guilty_task_sends_back_only_that_task() {
    // `a/**` impacts alpha, so a red alpha blames both tasks that touched `a/`; only one of
    // them makes it red when run alone.
    let w = world(
        "window = \"2s\"\n[[tier]]\nname = \"batch\"\nsuites = [\"alpha\", \"beta\"]\n",
        &[],
    );
    let fine_a = w.task("fine a", &[("a/fine.txt", "1")]);
    let bad = w.task("bad a", &[("a/red.alpha", "x")]);
    let other = w.task("bee", &[("b/ok.txt", "1")]);
    wait_for("the innocent tasks to land", 120, || {
        w.landed(fine_a) && w.landed(other)
    });
    wait_for("the culprit to be sent back", 60, || {
        w.sent_back(bad).is_some()
    });
    assert!(w.sent_back(fine_a).is_none());
    assert!(w.sent_back(other).is_none());
    assert!(w.on_main("a/fine.txt") && !w.on_main("a/red.alpha"));
}

#[test]
fn ask_with_a_scripted_reply_sends_back_the_one_task_it_names() {
    let _alone = scripted_alone();
    // No rung pins the red (the ladder has no impact or bisect step), so every task would go
    // back; the scripted session names the task whose diff adds `red.alpha`.
    let w = world(
        "window = \"2s\"\nllm_blame = true\n[[tier]]\nname = \"batch\"\nsuites = [\"alpha\"]\n[on_red]\nladder = [\"rerun-failed\", \"ask\"]\n",
        &[],
    );
    mason_daemon::blamejudge::script(Some(Box::new(|prompt: &str| -> Option<Value> {
        let mut id = None;
        let mut named = None;
        for l in prompt.lines() {
            if let Some(n) = l.strip_prefix("--- task #") {
                id = n.trim().parse::<u64>().ok();
            }
            if l.contains("red.alpha") {
                named = id;
            }
        }
        named.map(|t| {
            json!({"verdict": "send_back", "tasks": [t], "note": "alpha is red because of your file", "reason": "its diff adds red.alpha"})
        })
    })));
    let _reset = Reset;
    let one = w.task("one", &[("b/one.txt", "1")]);
    let bad = w.task("bad", &[("a/red.alpha", "x")]);
    let two = w.task("two", &[("b/two.txt", "1")]);
    wait_for("the culprit to be sent back", 120, || {
        w.sent_back(bad).is_some()
    });
    wait_for("the others to land", 120, || w.landed(one) && w.landed(two));
    assert!(w.sent_back(one).is_none() && w.sent_back(two).is_none());
}

#[test]
fn ask_with_no_named_task_sends_every_task_back_as_before() {
    let _alone = scripted_alone();
    let w = world(
        "window = \"2s\"\nllm_blame = true\n[[tier]]\nname = \"batch\"\nsuites = [\"alpha\"]\n[on_red]\nladder = [\"rerun-failed\", \"ask\"]\n",
        &[],
    );
    mason_daemon::blamejudge::script(Some(Box::new(|_: &str| {
        Some(json!({"verdict": "unsure", "reason": "cannot tell"}))
    })));
    let _reset = Reset;
    let one = w.task("one", &[("b/one.txt", "1")]);
    let bad = w.task("bad", &[("a/red.alpha", "x")]);
    wait_for("both to be sent back", 120, || {
        w.sent_back(bad).is_some() && w.sent_back(one).is_some()
    });
}

fn account_of(d: &mason_daemon::Daemon) -> String {
    let pid = d.project_id_by_name("scratch").unwrap();
    d.project(pid).unwrap().account.clone()
}

/// Takes every session slot of the project's account, so that a question has to wait.
fn hold_sessions(w: &W) -> Vec<mason_daemon::sched::Lease> {
    let account = account_of(&w.d);
    let slot = mason_daemon::sched::llm_resource(&account);
    let held: Vec<_> = (900..)
        .map_while(|t| {
            w.d.broker
                .try_acquire_expecting(
                    TaskId(t),
                    "held",
                    Rank::new(false, 0, 0, 0, t, false),
                    Needs::of(&[(slot.as_str(), 1)]),
                    None,
                )
                .ok()
        })
        .take(64)
        .collect();
    assert!(!held.is_empty() && held.len() < 64, "{}", held.len());
    held
}

/// A world whose red batch of two is put to the model while no session slot is free.
fn unanswered() -> (W, Vec<mason_daemon::sched::Lease>, TaskId, TaskId) {
    let w = world(
        "window = \"2s\"\nllm_blame = true\n[[tier]]\nname = \"batch\"\nsuites = [\"alpha\"]\n[on_red]\nladder = [\"rerun-failed\", \"ask\"]\n",
        &[],
    );
    let held = hold_sessions(&w);
    let one = w.task("one", &[("b/one.txt", "1")]);
    let bad = w.task("bad", &[("a/red.alpha", "x")]);
    wait_for("the question to queue for a slot", 120, || {
        w.d.broker.snapshot().to_string().contains(" blame")
    });
    (w, held, one, bad)
}

#[test]
fn the_question_stops_waiting_for_a_slot_when_the_cause_cap_is_reached() {
    let _alone = scripted_alone();
    let (w, _held, _one, _bad) = unanswered();
    let first = || {
        let rows = w.d.store.batches(Some("scratch"), 20).unwrap();
        rows.into_iter().min_by_key(|b| b.id).unwrap()
    };
    assert!(first().finished_at.is_none());
    w.d.landing()
        .advance_cause_clock(Duration::from_secs(3600));
    wait_for("the batch to end at its cap", 120, || {
        first().finished_at.is_some()
    });
    // The hunt ends without an answer: the pair is divided and nobody goes back (#4325).
    let row = first();
    for want in ["on_red.cause_cap", "nobody is sent back"] {
        assert!(row.note.contains(want), "{want}: {}", row.note);
    }
    assert!(row.parked.is_empty() && row.landed.is_empty(), "{row:?}");
}

#[test]
fn abandoning_the_batch_ends_the_wait_for_a_slot() {
    let _alone = scripted_alone();
    let (w, _held, one, bad) = unanswered();
    let batch =
        w.d.store
            .batches(Some("scratch"), 5)
            .unwrap()
            .into_iter()
            .find(|b| b.finished_at.is_none())
            .unwrap()
            .id;
    let (code, body) = abandon(&w, batch, "no session is coming");
    assert_eq!(code, 200, "{body}");
    wait_for("the batch to end as abandoned", 120, || {
        w.d.store
            .batch(batch)
            .unwrap()
            .is_some_and(|b| b.finished_at.is_some() && b.phase == "abandoned")
    });
    assert!(w.sent_back(one).is_none() && w.sent_back(bad).is_none());
}

#[test]
fn the_batch_says_it_waits_for_a_model_session() {
    let _alone = scripted_alone();
    let (w, _held, one, _) = unanswered();
    let account = account_of(&w.d);
    let says = format!("waiting for a model session for account {account}");
    wait_for("the batch to say what it waits for", 120, || {
        w.d.progress_of_task(one)
            .iter()
            .any(|p| p.message.contains(&says))
    });
}

/// Ends the scripted replies when a test ends, however it ends.
struct Reset;
impl Drop for Reset {
    fn drop(&mut self) {
        mason_daemon::blamejudge::script(None);
    }
}

static BLAME_SCRIPT: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// `blamejudge::script` is one process-wide slot, and tests run in parallel threads of this
/// binary: the two scripted tests hold this for their whole body so they never overlap.
fn scripted_alone() -> std::sync::MutexGuard<'static, ()> {
    BLAME_SCRIPT.lock().unwrap_or_else(|e| e.into_inner())
}
