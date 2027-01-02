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

/// #5060: the waiver follows its findings. A further commit that removes nothing more is
/// neither asked about again nor held for the owner at the gate.
#[test]
fn a_further_commit_with_no_new_removal_does_not_ask_again() {
    let commit = "git -c user.name=t -c user.email=t@t commit -qam";
    let drop_one = format!("grep -v second tests/sum.rs > t && mv t tests/sum.rs && {commit} drop");
    let script = json!({"steps": {"explore": [explore_turn()], "develop": [
        [{"sh": drop_one}, ask()],
        [{"sh": TASK_SCRIPT_COMMIT}, ask()],
        [{"call": {"tool": "submit_change", "args": {"summary": "done", "head": "$HEAD"}}}]
    ]}});
    let s = Scratch::new("test -f hello.txt", script);
    // The clone sits on another branch: the test the task will cut goes into the base.
    sh(&s.repo, &["checkout", "-q", "main"]);
    std::fs::create_dir_all(s.repo.join("tests")).unwrap();
    std::fs::write(
        s.repo.join("tests/sum.rs"),
        "#[test]\nfn sum() {\n    assert_eq!(1 + 1, 2); // first\n    assert_eq!(2 + 2, 4); // second\n}\n",
    )
    .unwrap();
    sh(&s.repo, &["add", "tests"]);
    sh(&s.repo, &["commit", "-qm", "a test"]);
    sh(&s.repo, &["push", "-q", "origin", "main"]);
    sh(&s.repo, &["checkout", "-q", "-"]);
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
    assert!(d.store.hold(t.0).unwrap().is_some(), "no waiver recorded");
    // Nobody approves anything more: it lands only if the waiver followed the new commit.
    wait_state(&d, t, State::Landed, 150);
    let w = d.world().unwrap();
    let asked: Vec<_> = w.decisions.values().filter(|x| x.task == t).collect();
    assert_eq!(asked.len(), 2, "{asked:?}");
    assert!(
        asked.iter().any(|x| x
            .answer
            .as_deref()
            .is_some_and(|a| a.starts_with(attention::ACK_PREFIX))),
        "{asked:?}"
    );
}
