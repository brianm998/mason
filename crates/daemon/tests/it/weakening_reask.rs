// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 2617: a `weakening` question asked again after the owner's "Waive" and a further
//! commit is a fresh card for the owner. The earlier answer is not replayed as an
//! "(acknowledged, not asked again)" answer, and no `reasked` card is raised.

use crate::support;
use mason_core::*;
use mason_daemon::attention;
use serde_json::{json, Value};
use std::time::Duration;
use support::*;

fn ask() -> Value {
    json!({"call": {"tool": "ask", "args": {
        "ask": "Should the weakening of this check be waived for this diff?",
        "why": "The task itself calls for removing the check, so only the owner can accept it.",
        "options": [
            {"label": "Waive", "recommended": true},
            {"label": "Restore the check"}
        ],
        "evidence": ["the diff removes an assertion"],
        "key": "weakening"
    }}})
}

#[test]
fn a_weakening_question_after_a_further_commit_reaches_the_owner() {
    let script = json!({"steps": {"explore": [explore_turn()],
        "develop": [[ask()], [{"sh": TASK_SCRIPT_COMMIT}, ask()], [{"sh": TASK_SCRIPT_COMMIT}, ask()]]}});
    let s = Scratch::new("test -f hello.txt", script);
    s.write_project(
        "scratch",
        "test -f hello.txt",
        "[self]\nholds = \"owner\"\nreview = \"owner\"\n",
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
    let (_, h) = attention::card_of(&d, &task_of(&d, t)).unwrap();
    attention::answer(&d, t, "1", &h, "brian").unwrap();
    // The agent commits and asks again: the card must stay open for the owner.
    wait_for("the question to be asked again", 90, || {
        let w = d.world().unwrap();
        w.decisions
            .values()
            .filter(|x| x.task == t && x.answer.is_none())
            .count()
            == 1
            && w.decisions.values().filter(|x| x.task == t).count() >= 2
    });
    let w = d.world().unwrap();
    for x in w.decisions.values().filter(|x| x.task == t) {
        let a = x.answer.clone().unwrap_or_default();
        assert!(!a.starts_with(attention::ACK_PREFIX), "acknowledged: {a}");
        assert!(!x.question.contains("\"reasked\""), "{}", x.question);
    }
    assert_eq!(task_of(&d, t).state, State::NeedsAttention);
}
