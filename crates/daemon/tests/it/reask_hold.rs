// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 2170: an agent that keeps asking the same question after the owner answered it is
//! acknowledged once, then the task waits for the owner; acknowledgements do not nest.

use crate::support;
use mason_core::*;
use mason_daemon::attention;
use serde_json::{json, Value};
use std::time::Duration;
use support::*;

fn ask_turn() -> Value {
    json!([{"call": {"tool": "ask", "args": {
        "ask": "Should the token expire after one hour or one day?",
        "why": "The ticket does not say and the security notes are silent on it.",
        "options": [
            {"label": "One hour, with refresh tokens", "recommended": true},
            {"label": "One day, without refresh tokens"}
        ],
        "evidence": ["the ticket only says 'tokens expire'"],
        "key": "weakening"
    }}}])
}

#[test]
fn a_third_ask_of_one_key_holds_the_task_for_the_owner() {
    let s = Scratch::new(
        "test -f hello.txt",
        json!({"steps": {"explore": [explore_turn()],
            "develop": [ask_turn(), ask_turn(), ask_turn(), ask_turn(), develop_turn()]}}),
    );
    let d = s.start_with(|c| {
        c.owner_names = vec!["brian".to_string()];
        c.reload_interval = Duration::from_millis(100);
    });
    let t = file_task_as(
        &d,
        "Loops",
        "Please do it.",
        true,
        TrustSource::Owner,
        false,
    );
    wait_state(&d, t, State::NeedsAttention, 60);
    let (_, h) = attention::card_of(&d, &task_of(&d, t)).unwrap();
    attention::answer(&d, t, "1", &h, "brian").unwrap();
    // Wait for the held question: the owner's card, the ack, and the hold card.
    let deadline = std::time::Instant::now() + Duration::from_secs(90);
    loop {
        let w = d.world().unwrap();
        let n = w.decisions.values().filter(|x| x.task == t).count();
        let open = w
            .decisions
            .values()
            .any(|x| x.task == t && x.answer.is_none());
        if n >= 3 && open {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the task was never held"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    let w = d.world().unwrap();
    assert_eq!(w.tasks[&t].state, State::NeedsAttention);
    let decisions: Vec<_> = w.decisions.values().filter(|x| x.task == t).collect();
    assert_eq!(
        decisions.len(),
        3,
        "the owner's question, one acknowledgement, the hold"
    );
    let ack = decisions[1].answer.as_deref().unwrap();
    assert_eq!(
        ack.matches("(acknowledged, not asked again)").count(),
        1,
        "{ack}"
    );
    assert!(decisions[2].question.contains("again after your answer"));
    // Two develop sessions followed the answer; there are three in all.
    let runs = w
        .step_runs
        .values()
        .filter(|r| r.task == t && r.step == State::Developing)
        .count();
    assert_eq!(runs, 3, "the first asked, then two after the answer");
    let notes = std::fs::read_to_string(d.cfg.task_dir(t.0).join("decisions.txt")).unwrap();
    assert_eq!(notes.matches("You asked:").count(), 2, "{notes}");
}
