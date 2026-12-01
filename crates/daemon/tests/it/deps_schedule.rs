// SPDX-License-Identifier: GPL-3.0-or-later

//! s1419: a `kind = "deps"` schedule on a real daemon and a fixture project. The command prints
//! a list committed to the base; one task is filed per group, and a group task whose branch
//! conflicts with the base is filed again.

use crate::support;
use mason_core::*;
use mason_daemon::Daemon;
use serde_json::json;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use support::*;

const TITLE: &str = "Dependency updates: cargo, patch";

fn schedule(extra: &str) -> String {
    format!(
        "[schedule.deps]\nkind = \"deps\"\nevery = \"weekly\"\ncommand = \"echo noise >&2; cat deps.tsv\"\n{extra}"
    )
}

/// A release of `name`, `days` old.
fn release(name: &str, days: u64) -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    format!(
        "cargo\t{name}\t1.0.0\t1.0.1\t{}\thttps://example.com/{name}\n",
        now - days * 86_400
    )
}

fn world(extra: &str, list: &str) -> (Scratch, Arc<Daemon>) {
    let s = Scratch::new("true", json!({}));
    s.write_project("scratch", "true", &schedule(extra));
    s.push_files(&[("deps.tsv", list), ("Cargo.toml", "one\n")], "fixture");
    let d = s.start();
    (s, d)
}

fn run(d: &Arc<Daemon>) -> String {
    mason_daemon::introspect::run_now(d, "scratch/deps").unwrap()
}

/// The group's tasks, oldest first.
fn group_tasks(d: &Arc<Daemon>) -> Vec<Task> {
    let w = d.world().unwrap();
    w.tasks
        .values()
        .filter(|t| t.title == TITLE)
        .cloned()
        .collect()
}

#[test]
fn one_grouped_task_is_proposed_for_the_release_old_enough() {
    let list = format!("{}{}", release("young", 3), release("settled", 10));
    let (_s, d) = world("", &list);
    let said = run(&d);
    assert!(said.contains("1 too young"), "{said}");
    assert!(said.contains("proposed #"), "{said}");
    assert_eq!(d.world().unwrap().tasks.len(), 1, "{said}");
    let t = &group_tasks(&d)[0];
    assert_eq!(t.state, State::Proposed);
    assert_eq!(t.priority, Priority::Normal);
    assert!(t.body.contains("`settled` 1.0.0 -> 1.0.1"), "{}", t.body);
    assert!(t.body.contains("https://example.com/settled"), "{}", t.body);
    assert!(!t.body.contains("young"), "{}", t.body);
    // The open task stands: a second run files nothing.
    let again = run(&d);
    assert!(again.contains("filed nothing"), "{again}");
    assert_eq!(d.world().unwrap().tasks.len(), 1);
}

#[test]
fn a_level_named_in_queue_is_filed_as_queued() {
    let (_s, d) = world("queue = [\"patch\"]\n", &release("settled", 10));
    let said = run(&d);
    assert!(said.contains("queued #"), "{said}");
    let tasks = group_tasks(&d);
    assert_eq!(tasks.len(), 1, "{said}");
    assert_ne!(tasks[0].state, State::Proposed);
}

#[test]
fn a_malformed_line_fails_the_run_and_files_nothing() {
    let list = format!("{}cargo\tbroken\n", release("settled", 10));
    let (_s, d) = world("", &list);
    let said = run(&d);
    assert!(said.starts_with("failed:"), "{said}");
    assert!(said.contains("line 2:"), "{said}");
    assert!(d.world().unwrap().tasks.is_empty(), "{said}");
}

#[test]
fn a_conflicted_group_task_is_filed_again_and_a_clean_one_is_left_alone() {
    let (s, d) = world("", &release("settled", 10));
    run(&d);
    let first = group_tasks(&d)[0].id;
    let pid = d.project_id_by_name("scratch").unwrap();
    let branch = d.project(pid).unwrap().branch(first.0);
    // The task's work, as a branch off the base.
    sh(&s.repo, &["fetch", "-q", "origin"]);
    sh(&s.repo, &["checkout", "-q", "-b", &branch, "origin/main"]);
    std::fs::write(s.repo.join("Cargo.toml"), "task\n").unwrap();
    sh(&s.repo, &["commit", "-q", "-am", "update"]);
    sh(&s.repo, &["checkout", "-q", "owner-work"]);

    // The base moves elsewhere: the branch still merges.
    s.push_files(&[("other.txt", "x\n")], "elsewhere");
    let clean = run(&d);
    assert!(clean.contains("filed nothing"), "{clean}");
    assert_eq!(group_tasks(&d).len(), 1);
    assert_eq!(state_of(&d, first), State::Proposed);

    // The base moves the same line: regenerated from the base.
    s.push_files(&[("Cargo.toml", "base\n")], "same line");
    let said = run(&d);
    assert!(
        said.contains(&format!("in place of the conflicted #{first}")),
        "{said}"
    );
    assert_eq!(state_of(&d, first), State::Canceled);
    let tasks = group_tasks(&d);
    assert_eq!(tasks.len(), 2, "{said}");
    assert_eq!(tasks[1].state, State::Proposed);
    wait_for("the conflicted branch to be deleted", 60, || {
        !mason_landing::git::branch_exists(&s.repo, &branch)
    });
}
