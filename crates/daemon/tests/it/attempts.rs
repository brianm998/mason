// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 1392: after a repeated red, `develop_attempts` runs two develop sessions in separate
//! worktrees, keeps the first green one and removes the other. Off by default.

use crate::support;
use mason_core::*;
use serde_json::{json, Value};
use support::*;

/// A develop turn with a new commit each time. Only the session told it is attempt B makes the
/// test pass.
fn turn() -> Value {
    json!([
        {"sh": "uuidgen > round.txt; case \"$FAKE_PROMPT\" in *'You are attempt B'*) echo ok > fixed.txt;; esac; git add -A && git -c user.name=t -c user.email=t@t commit -qm round"},
        {"call": {"tool": "submit_change", "args": {"summary": "a round", "head": "$HEAD"}}}
    ])
}

fn script() -> Value {
    json!({"steps": {"explore": [explore_turn()], "develop": [turn(), turn(), turn(), turn()]}})
}

fn develop_launches(d: &std::sync::Arc<mason_daemon::Daemon>, t: TaskId) -> Vec<u64> {
    d.store
        .launches_for_task(t.0)
        .unwrap()
        .into_iter()
        .filter(|l| l.step == "develop" && l.kind == "launch")
        .map(|l| l.run)
        .collect()
}

#[test]
fn a_twice_red_task_gets_two_attempts_and_lands_the_green_one() {
    let s = Scratch::new("test -f fixed.txt", script());
    s.write_project(
        "scratch",
        "test -f fixed.txt",
        "max_test_rounds = 4\ndevelop_attempts = true",
    );
    let d = s.start();
    let t = file_task(&d, "Two attempts");
    wait_state(&d, t, State::Landed, 600);

    // Two rounds of one session, then one round of two.
    let runs = develop_launches(&d, t);
    assert_eq!(runs.len(), 4, "{runs:?}");
    assert_ne!(runs[0], runs[1], "{runs:?}");
    assert_eq!(runs[2], runs[3], "{runs:?}");

    // The passing attempt is what landed.
    let files = sh(&s.origin, &["ls-tree", "--name-only", "main"]);
    assert!(files.lines().any(|f| f == "fixed.txt"), "{files}");

    // The record.
    let lines = mason_daemon::attempts::lines(&d.task_dir(t));
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(
        lines[0].contains("2 attempts, winner B, saved 1 round(s)"),
        "{lines:?}"
    );

    // The other worktree and branch are gone.
    let p = d.project(d.project_id_by_name("scratch").unwrap()).unwrap();
    let wt = p.worktree(&d.cfg, t.0);
    let alt = wt.with_file_name(format!("{}-alt", t.0));
    assert!(!alt.exists(), "{}", alt.display());
    let branches = sh(&s.repo, &["branch", "--format=%(refname:short)"]);
    assert!(!branches.lines().any(|b| b.ends_with("-alt")), "{branches}");
    let trees = sh(&s.repo, &["worktree", "list"]);
    assert!(!trees.contains("-alt"), "{trees}");
}

#[test]
fn without_the_option_each_round_is_one_session_and_there_is_no_second_worktree() {
    let s = Scratch::new("test -f fixed.txt", script());
    s.write_project("scratch", "test -f fixed.txt", "max_test_rounds = 3");
    let d = s.start();
    let t = file_task(&d, "One attempt");
    wait_state(&d, t, State::Failed, 600);

    let runs = develop_launches(&d, t);
    let mut distinct = runs.clone();
    distinct.dedup();
    assert!(runs.len() >= 3, "{runs:?}");
    assert_eq!(runs, distinct, "one session per round");
    assert!(mason_daemon::attempts::lines(&d.task_dir(t)).is_empty());
    let branches = sh(&s.repo, &["branch", "--format=%(refname:short)"]);
    assert!(!branches.lines().any(|b| b.ends_with("-alt")), "{branches}");
}
