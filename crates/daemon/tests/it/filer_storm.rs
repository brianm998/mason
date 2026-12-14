// SPDX-License-Identifier: GPL-3.0-or-later

//! #2358: the known-red filer's storm brake, its need for kept output, and over-limit scripts
//! filed as slow (normal priority, no ledger entry).

use crate::support::*;
use mason_core::*;
use mason_daemon::basecheck::{filer_alerts, record_red, Seen};
use serde_json::json;
use std::sync::Arc;

/// The scratch world and its daemon. The caller keeps the world for the test's length and lets
/// it drop at the end: forgetting it leaked its world slot for the rest of the `it` binary, and
/// once this file's tests had leaked them all, every later test waited the full slot patience.
fn daemon() -> (Scratch, Arc<mason_daemon::Daemon>) {
    let card = json!({
        "ask": "Should the token expire after one hour or one day?",
        "why": "The ticket does not say and the security notes are silent on it.",
        "options": [{"label": "One hour", "recommended": true}, {"label": "One day"}],
        "evidence": ["the ticket"],
        "key": "k"
    });
    let s = Scratch::new(
        "false",
        json!({"steps": {"explore": [[{"call": {"tool": "ask", "args": card}}]]}}),
    );
    let d = s.start();
    (s, d)
}

fn seen<'a>(d: &Arc<mason_daemon::Daemon>, base: &'a str, tail: &'a str) -> Seen<'a> {
    Seen {
        project: d.project_id_by_name("scratch").unwrap(),
        project_name: "scratch",
        task: 0,
        step: "tests",
        base,
        cmd: "cargo test",
        log_tail: tail,
        run: None,
        follows: None,
    }
}

fn tasks(d: &Arc<mason_daemon::Daemon>) -> Vec<Task> {
    d.world().unwrap().tasks.values().cloned().collect()
}

#[test]
fn twenty_failures_at_one_base_are_one_task_listing_them_all() {
    let (_s, d) = daemon();
    let names: Vec<String> = (0..20).map(|i| format!("mod{i}::case")).collect();
    let out = record_red(
        &d,
        "tests",
        &seen(&d, "aaaaaaaaaa01", "assertion failed"),
        &names,
    );
    assert_eq!(out.len(), 20);
    let filed: Vec<Task> = tasks(&d)
        .into_iter()
        .filter(|t| t.title.contains("fail"))
        .collect();
    assert_eq!(filed.len(), 1);
    for n in &names {
        assert!(filed[0].body.contains(n.as_str()));
    }
    assert!(filer_alerts(&d)
        .iter()
        .any(|a| a.2.contains("merged into one task")));
}

#[test]
fn a_few_failures_with_output_are_still_filed_at_once() {
    let (_s, d) = daemon();
    let names: Vec<String> = (0..3).map(|i| format!("few{i}::case")).collect();
    record_red(
        &d,
        "tests",
        &seen(&d, "aaaaaaaaaa02", "assertion failed"),
        &names,
    );
    let n = tasks(&d)
        .iter()
        .filter(|t| t.title.contains("fail"))
        .count();
    assert_eq!(n, 3);
}

#[test]
fn no_kept_output_means_no_task_and_one_attention_line() {
    let (_s, d) = daemon();
    let names = vec!["lonely::case".to_string()];
    let tail = "(none kept: filed because the known-red entry had no fix task)";
    record_red(&d, "tests", &seen(&d, "aaaaaaaaaa03", tail), &names);
    record_red(&d, "tests", &seen(&d, "aaaaaaaaaa03", tail), &names);
    assert!(tasks(&d).iter().all(|t| !t.title.contains("lonely")));
    let lines = filer_alerts(&d)
        .into_iter()
        .filter(|a| a.2.contains("lonely::case"))
        .count();
    assert_eq!(lines, 1);
}

#[test]
fn a_script_over_its_limit_is_a_normal_slow_task_and_not_in_the_ledger() {
    let (_s, d) = daemon();
    let names = vec!["s06 (over 900 s)".to_string()];
    let out = record_red(&d, "tests", &seen(&d, "aaaaaaaaaa04", "killed"), &names);
    assert!(out[0].1.is_some());
    let all = tasks(&d);
    let slow: Vec<&Task> = all.iter().filter(|t| t.title.contains("is slow")).collect();
    assert_eq!(slow.len(), 1);
    assert_eq!(slow[0].priority, Priority::Normal);
    assert!(slow[0].title.contains("s06 is slow (over 900 s at base"));
    assert!(d
        .store
        .ledger()
        .unwrap()
        .iter()
        .all(|r| !r.test.contains("s06")));
}
