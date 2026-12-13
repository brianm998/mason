// SPDX-License-Identifier: GPL-3.0-or-later

//! A `steps_run` entry with status `pending` (the owner sent the answer without ticking the step)
//! is accepted and named in the waiting agent's note as not ticked; an unknown status is still
//! refused; a step missing from the list still says `not reported`.

use crate::support;
use mason_core::*;
use mason_daemon::{attention, ownersteps, Daemon};
use serde_json::{json, Value};
use std::sync::Arc;
use support::*;

fn step(run: &str) -> Value {
    json!({"host": "coordinator", "dir": "/tmp", "run": run, "why": "needed", "expect": "ok"})
}

fn world() -> (Scratch, Arc<Daemon>) {
    let s = Scratch::new(
        "test -f hello.txt",
        json!({"steps": {
            "explore": [explore_turn()],
            "develop": [
                [{"call": {"tool": "ask", "args": {
                    "ask": "How should it be fixed?", "why": "Only the owner can.",
                    "options": [
                        {"label": "Do both steps", "recommended": true,
                         "owner_steps": [step("first-step"), step("second-step")]},
                        {"label": "Leave it"}],
                    "evidence": ["log"]}}}],
                develop_turn()],
        }}),
    );
    let d = s.start_with(|c| c.owner_names = vec!["brian".to_string()]);
    (s, d)
}

#[test]
fn a_pending_step_is_named_as_not_ticked_and_bad_or_missing_ones_keep_their_meaning() {
    let (_s, d) = world();
    let t = file_task_as(&d, "Needs steps", "Do it.", true, TrustSource::Owner, false);
    wait_state(&d, t, State::NeedsAttention, 60);
    let (c, h) = attention::card_of(&d, &task_of(&d, t)).expect("a card");

    let note = |run: Value| ownersteps::steps_run_note(&d, t, &h, &c, 0, &run);

    let ok =
        note(json!({"version": 0, "steps": [{"status": "done"}, {"status": "pending"}]})).unwrap();
    assert!(ok.contains("first-step - done."), "{ok}");
    assert!(
        ok.contains("second-step - not ticked by the owner."),
        "{ok}"
    );

    let err = note(json!({"version": 0, "steps": [{"status": "done"}, {"status": "maybe"}]}))
        .unwrap_err();
    assert!(err.contains("pending"), "{err}");

    let missing = note(json!({"version": 0, "steps": [{"status": "done"}]})).unwrap();
    assert!(missing.contains("second-step - not reported."), "{missing}");

    // End to end: the answer reaches the resumed agent's notes.
    let run = json!({"version": 0, "steps": [{"status": "done"}, {"status": "pending"}]});
    attention::answer_with_steps(&d, t, "1", &h, "brian", None, Some(&run)).unwrap();
    wait_state(&d, t, State::Landed, 90);
    let notes = std::fs::read_to_string(d.cfg.task_dir(t.0).join("decisions.txt")).unwrap();
    assert!(
        notes.contains("second-step - not ticked by the owner."),
        "{notes}"
    );
}
