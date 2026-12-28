// SPDX-License-Identifier: GPL-3.0-or-later

//! Owner steps that are work by hand (task 3785): prose in `run` is refused without ever being
//! run, and a step with no command reaches the card and can be answered.

use crate::support;
use mason_adapter_api::card;
use mason_core::*;
use mason_daemon::{attention, ownersteps, Daemon};
use serde_json::{json, Value};
use std::path::Path;
use std::sync::Arc;
use support::*;

fn card_with(steps: Value) -> Value {
    json!({
        "ask": "How should the build tools be installed?",
        "why": "Only the owner can install software on that machine.",
        "options": [
            {"label": "You install the tools, then MASON retries", "recommended": true,
             "owner_steps": steps},
            {"label": "Leave the build as it is"}
        ]
    })
}

fn world(card: Value) -> (Scratch, Arc<Daemon>) {
    let s = Scratch::new(
        "test -f hello.txt",
        json!({"steps": {
            "explore": [explore_turn()],
            "develop": [[{"call": {"tool": "ask", "args": card}}], develop_turn()],
        }}),
    );
    let d = s.start_with(|c| c.owner_names = vec!["brian".to_string()]);
    (s, d)
}

fn waiting_card(d: &Arc<Daemon>) -> (TaskId, card::Card, String) {
    let t = file_task_as(
        d,
        "Needs tools",
        "Please do it.",
        true,
        TrustSource::Owner,
        false,
    );
    wait_state(d, t, State::NeedsAttention, 60);
    let (c, h) = attention::card_of(d, &task_of(d, t)).expect("a card");
    (t, c, h)
}

/// Text that would make `marker` if a shell ran it: the first line is a good command, the second
/// does not parse.
fn prose(marker: &Path) -> String {
    format!(
        "touch '{}'\nopen the installer (Temurin) and follow it",
        marker.display()
    )
}

#[test]
fn prose_in_run_is_refused_and_never_executed() {
    let dir = tempfile::tempdir().unwrap();
    let marker = dir.path().join("ran");
    let run = prose(&marker);
    assert_eq!(card::prose_run(&run), None, "only bash -n can tell");
    let (_s, d) = world(card_with(
        json!([{"host": "any", "run": run, "why": "the build needs a JDK"}]),
    ));
    let (t, c, _) = waiting_card(&d);
    assert_eq!(c.origin, card::Origin::Fallback);
    assert!(
        c.problems
            .iter()
            .any(|p| p.contains("is not a bash command")),
        "{:?}",
        c.problems
    );
    // The owner sees it as text, never in a code box.
    let step = &c.options[0].owner_steps[0];
    assert!(step.run.is_empty(), "{step:?}");
    assert!(step.why.contains("open the installer"), "{step:?}");

    // A revision from the steps chat is refused the same way and stores nothing.
    let sid = ownersteps::open_session(&d, t, 1, "brian").unwrap()["session"]["id"]
        .as_u64()
        .unwrap();
    for bad in [
        prose(&marker),
        format!("Install it; touch '{}'", marker.display()),
    ] {
        let args = json!({"option": 1, "why": "w", "steps": [
            {"host": "any", "run": bad, "why": "w"}]});
        let e = ownersteps::revise(&d, sid, &args).unwrap_err();
        assert!(e.contains("steps[0].run: is not a bash command"), "{e}");
    }
    let (card, hash) = attention::card_of(&d, &task_of(&d, t)).unwrap();
    assert_eq!(
        attention::card_json_for(&d, t, &card, &hash)["options"][0]["steps_version"],
        0
    );
    assert!(!marker.exists(), "the text was executed");
}

#[test]
fn a_step_by_hand_reaches_the_card_and_can_be_answered() {
    let (_s, d) = world(card_with(json!([
        {"why": "Install a JDK 21 with the vendor's installer", "expect": "java -version says 21"}
    ])));
    let (t, c, h) = waiting_card(&d);
    assert_eq!(c.origin, card::Origin::Agent, "{:?}", c.problems);
    let v = attention::card_json_for(&d, t, &c, &h);
    let step = &v["options"][0]["owner_steps"][0];
    assert_eq!(step["run"], "");
    assert_eq!(step["why"], "Install a JDK 21 with the vendor's installer");
    assert_eq!(step["expect"], "java -version says 21");

    let run = json!({"version": 0, "steps": [{"status": "done"}]});
    attention::answer_with_steps(&d, t, "1", &h, "brian", None, Some(&run)).unwrap();
    wait_state(&d, t, State::Landed, 90);
    let notes = std::fs::read_to_string(d.cfg.task_dir(t.0).join("decisions.txt")).unwrap();
    assert!(
        notes.contains("Install a JDK 21 with the vendor's installer - done."),
        "{notes}"
    );
}
