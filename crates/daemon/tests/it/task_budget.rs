// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 2171: a task whose sessions or tokens go past `[task_budget]` is held for the owner
//! before the next session starts; raising its limit lets it go on. No timing assertions: the
//! states and the recorded sessions are what is read.

use crate::support::*;
use mason_core::*;
use mason_daemon::config::TaskBudgetCfg;
use mason_daemon::task_budget;

fn cfg(sessions: u64, fresh: u64) -> TaskBudgetCfg {
    TaskBudgetCfg {
        max_sessions: sessions,
        max_fresh_tokens: fresh,
        max_total_tokens: 0,
    }
}

fn sessions(d: &std::sync::Arc<mason_daemon::Daemon>, t: TaskId) -> usize {
    d.store.usage_runs_of_task(t.0).unwrap().len()
}

/// Tests that always fail: the task keeps being sent back to develop.
fn looping(b: TaskBudgetCfg) -> (Scratch, std::sync::Arc<mason_daemon::Daemon>) {
    // Every develop round commits a file of its own, so each can be submitted.
    let develop: Vec<serde_json::Value> = (0..8)
        .map(|i| {
            serde_json::json!([
                {"sh": format!("echo {i} > round{i}.txt && git add -A && git -c user.name=t -c user.email=t@t commit -qm 'round {i}'")},
                {"call": {"tool": "submit_change", "args": {"summary": "a round", "head": "$HEAD"}}}
            ])
        })
        .collect();
    let s = Scratch::new(
        "false",
        serde_json::json!({"steps": {"explore": [explore_turn()], "develop": develop}}),
    );
    let d = s.start_with(move |c| c.task_budget = b);
    (s, d)
}

#[test]
fn a_task_sent_back_again_and_again_is_held_before_the_fourth_session() {
    let (_s, d) = looping(cfg(3, 0));
    let t = file_task(&d, "Loops");
    wait_state(&d, t, State::NeedsAttention, 120);
    // Explore, develop, develop: the fourth never started.
    assert_eq!(sessions(&d, t), 3);
    let (_, key) = {
        let w = d.world().unwrap();
        let task = w.tasks.get(&t).unwrap().clone();
        let (card, hash) = mason_daemon::attention::card_of(&d, &task).unwrap();
        assert_eq!(card.key, task_budget::KEY);
        assert!(card.ask.contains("3 sessions"), "{}", card.ask);
        assert!(card.evidence.iter().any(|e| e.contains("step `develop`")));
        (card, hash)
    };
    assert!(!key.is_empty());
    let v = task_budget::view(&d, t);
    assert_eq!(
        (v["sessions"].as_u64(), v["max_sessions"].as_u64()),
        (Some(3), Some(3))
    );
    assert_eq!(v["held"], true);
}

#[test]
fn raising_the_limit_lets_the_task_continue() {
    let (_s, d) = looping(cfg(3, 0));
    let t = file_task(&d, "Raised");
    wait_state(&d, t, State::NeedsAttention, 120);
    assert_eq!(sessions(&d, t), 3);
    task_budget::raise(&d, t).unwrap();
    // A fourth session starts (the limit is 6 now).
    wait_for("a fourth session", 120, || sessions(&d, t) > 3);
    assert_eq!(task_budget::view(&d, t)["max_sessions"].as_u64(), Some(6));
}

#[test]
fn a_fresh_token_limit_holds_it_the_same_way() {
    // The fake agent reports 154 fresh tokens a session: 300 is reached after two.
    let (_s, d) = looping(cfg(0, 300));
    let t = file_task(&d, "Fresh");
    wait_state(&d, t, State::NeedsAttention, 120);
    assert_eq!(sessions(&d, t), 2);
    let v = task_budget::view(&d, t);
    assert!(v["fresh_tokens"].as_u64().unwrap() >= 300);
}
