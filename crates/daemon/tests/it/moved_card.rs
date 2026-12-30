// SPDX-License-Identifier: GPL-3.0-or-later

//! A waiting question says when its branch has moved (task 4638).

use crate::support;
use mason_core::*;
use mason_daemon::attention;
use mason_daemon::movedcard::LOOK_AGAIN;
use mason_daemon::owner_wait;
use mason_daemon::Daemon;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;
use support::*;

const H: u64 = 3_600_000;

fn ask(question: &str) -> Value {
    json!([{"call": {"tool": "ask", "args": {
        "ask": question,
        "why": "The ticket does not say and nothing else in the repository settles it.",
        "options": [
            {"label": "Say hello", "recommended": true},
            {"label": "Say hi"}
        ],
        "evidence": ["the ticket only says 'greet'"],
        "key": "low-risk:greeting"
    }}}])
}

/// A task waiting on the first question of `develop`.
fn waiting(develop: Vec<Value>) -> (Scratch, Arc<Daemon>, TaskId) {
    let s = Scratch::new(
        "test -f hello.txt",
        json!({"steps": {"explore": [explore_turn()], "develop": develop}}),
    );
    let d = s.start_with(|c| {
        c.owner_names = vec!["brian".to_string()];
        c.reload_interval = Duration::from_millis(100);
    });
    let t = file_task_as(&d, "Asks", "Please do it.", true, TrustSource::Owner, false);
    wait_state(&d, t, State::NeedsAttention, 90);
    (s, d, t)
}

fn card(d: &Arc<Daemon>, t: TaskId) -> (mason_adapter_api::card::Card, String) {
    attention::card_of(d, &task_of(d, t)).expect("an open question")
}

fn worktree(d: &Arc<Daemon>, t: TaskId) -> std::path::PathBuf {
    let p = d.project(task_of(d, t).project).unwrap();
    p.worktree(&d.cfg, t.0)
}

fn head(d: &Arc<Daemon>, t: TaskId) -> String {
    sh(&worktree(d, t), &["rev-parse", "HEAD"])
        .trim()
        .to_string()
}

/// Commit on the task's branch and wait until the card says so. Returns the new head.
fn move_branch(d: &Arc<Daemon>, t: TaskId) -> String {
    sh(
        &worktree(d, t),
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "pushed meanwhile",
        ],
    );
    wait_for("the card to say the branch moved", 60, || {
        card(d, t).0.why.starts_with("The branch has moved")
    });
    head(d, t)
}

#[test]
fn a_card_whose_branch_moved_says_so_and_keeps_its_hash_and_option_numbers() {
    let (_s, d, t) = waiting(vec![ask("Hello or hi?"), develop_turn()]);
    let old = head(&d, t);
    let (before, hash) = card(&d, t);
    let new = move_branch(&d, t);
    let (after, moved_hash) = card(&d, t);
    assert_eq!(moved_hash, hash);
    assert_eq!(after.options[..before.options.len()], before.options[..]);
    assert_eq!(after.options.len(), before.options.len() + 1);
    assert_eq!(after.options.last().unwrap().label, LOOK_AGAIN);
    let line = format!(
        "The branch has moved since this was asked: `{}` to `{}`, 1 commits.",
        &old[..10],
        &new[..10]
    );
    assert!(after.why.starts_with(&line), "{}", after.why);
    assert!(after.why.ends_with(&before.why), "{}", after.why);

    // Any other answer tells the agent both heads.
    let said = attention::answer(&d, t, "1", &hash, "brian").unwrap();
    assert!(said.starts_with("Say hello"), "{said}");
    assert!(said.contains(&old) && said.contains(&new), "{said}");
}

#[test]
fn look_again_resumes_the_agent_with_both_heads_and_its_next_question_reaches_the_owner() {
    let out = tempfile::tempdir().unwrap();
    let note = out.path().join("prompt");
    let mut second = ask("Still hello or hi?");
    second.as_array_mut().unwrap().insert(
        0,
        json!({"sh": format!("printf '%s' \"$FAKE_PROMPT\" > '{}'", note.display())}),
    );
    let (_s, d, t) = waiting(vec![ask("Hello or hi?"), second, develop_turn()]);
    let old = head(&d, t);
    let (_, hash) = card(&d, t);
    let new = move_branch(&d, t);
    attention::answer(&d, t, "3", &hash, "brian").unwrap();
    // The same key again: asked, not acknowledged with the "Look again".
    wait_for("the second question", 90, || {
        task_of(&d, t).state == State::NeedsAttention && card(&d, t).0.ask == "Still hello or hi?"
    });
    let prompt = std::fs::read_to_string(&note).unwrap();
    for part in [
        "Hello or hi?",
        old.as_str(),
        new.as_str(),
        "pushed meanwhile",
        "fetch_ci",
    ] {
        assert!(prompt.contains(part), "{part}: {prompt}");
    }
}

#[test]
fn expiry_does_not_answer_a_moved_card() {
    let (_s, d, t) = waiting(vec![ask("Hello or hi?"), develop_turn()]);
    let (_, hash) = card(&d, t);
    move_branch(&d, t);
    let now = mason_daemon::daemon::now_ms();
    let (taken, _) = owner_wait::expire(&d, now + 25 * H);
    assert!(taken.is_empty(), "{taken:?}");
    for option in ["1", "3"] {
        let (code, why) = attention::answer_as_expiry(&d, t, option, &hash).unwrap_err();
        assert_eq!(code, 403, "{why}");
    }
    assert_eq!(task_of(&d, t).state, State::NeedsAttention);
}
