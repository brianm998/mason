// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 3430: a fix task for a red that develop has already fixed is not filed again, and an open
//! one is closed or told.

use crate::support;
use mason_core::*;
use mason_daemon::basecheck::{record_red, Fix, Seen};
use mason_daemon::fix_moot;
use mason_store::BaseProfile;
use serde_json::json;
use std::sync::Arc;
use support::*;

const T: &str = "access::tests::every_route_has_one_row";

fn start() -> (Scratch, Arc<mason_daemon::Daemon>) {
    let slow = json!([{"sh": "sleep 120"}]);
    let s = Scratch::new(
        "true",
        json!({"steps": {"explore": [explore_turn()], "develop": [slow]}}),
    );
    let d = s.start();
    (s, d)
}

/// A new empty commit on the scratch clone: its hash.
fn commit(s: &Scratch, msg: &str) -> String {
    sh(
        &s.repo,
        &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "--allow-empty", "-qm", msg],
    );
    sh(&s.repo, &["rev-parse", "HEAD"]).trim().to_string()
}

fn green_at(d: &Arc<mason_daemon::Daemon>, base: &str) {
    let p = BaseProfile {
        names: vec![T.to_string()],
        executed: 1,
        ..Default::default()
    };
    d.store.put_baseline_profile(base, "unit", &p, 1_000).unwrap();
}

fn red_at(d: &Arc<mason_daemon::Daemon>, base: &str) -> Vec<(String, Option<Fix>)> {
    let pid = d.project_id_by_name("scratch").unwrap();
    let seen = Seen {
        project: pid,
        project_name: "scratch",
        task: 7,
        step: "unit",
        base,
        cmd: "cargo test",
        log_tail: "tail",
        run: None,
        follows: None,
    };
    record_red(d, "unit", &seen, &[T.to_string()])
}

fn fix_tasks(d: &Arc<mason_daemon::Daemon>) -> Vec<Task> {
    let mut v: Vec<Task> = d
        .world()
        .unwrap()
        .tasks
        .values()
        .filter(|t| t.title.contains(" fails on "))
        .cloned()
        .collect();
    v.sort_by_key(|t| t.id.0);
    v
}

fn cancel(d: &Arc<mason_daemon::Daemon>, t: TaskId) {
    d.emit(EventKind::Canceled {
        task: t,
        delete_branch: false,
    })
    .unwrap();
}

#[test]
fn a_red_seen_at_a_base_older_than_a_green_one_files_no_new_fix_after_the_first_was_cancelled() {
    let (s, d) = start();
    let a = commit(&s, "a");
    let b = commit(&s, "b");
    red_at(&d, &a);
    let first = fix_tasks(&d);
    assert_eq!(first.len(), 1);
    cancel(&d, first[0].id);
    green_at(&d, &b);
    let out = red_at(&d, &a);
    assert_eq!(out[0].1, None, "nothing is filed for a red that was fixed");
    assert_eq!(fix_tasks(&d).len(), 1, "no second task");
    let moot = d.store.interventions(0).unwrap();
    assert!(moot.iter().any(|i| i.kind == "fix_moot"), "{moot:?}");
}

#[test]
fn a_red_at_a_base_after_the_green_one_files_a_new_fix() {
    let (s, d) = start();
    let a = commit(&s, "a");
    let b = commit(&s, "b");
    let c = commit(&s, "c");
    red_at(&d, &a);
    cancel(&d, fix_tasks(&d)[0].id);
    green_at(&d, &b);
    let out = red_at(&d, &c);
    assert!(matches!(out[0].1, Some(Fix::Task(_))), "{out:?}");
    assert_eq!(fix_tasks(&d).len(), 2);
}

fn fix_body(base: &str) -> String {
    format!(
        "`{T}` fails on `{base}` (a run over the base), so it fails.\n\n\
         The tests, all of one class, to fix together:\n- `{T}`\n"
    )
}

fn file_fix(d: &Arc<mason_daemon::Daemon>, base: &str, later: bool) -> TaskId {
    let pid = d.project_id_by_name("scratch").unwrap();
    let a = d
        .emit(EventKind::TaskFiled {
            project: pid,
            title: format!("{T} fails on {}", &base[..10]),
            body: fix_body(base),
            priority: Priority::Urgent,
            trust: TrustSource::Owner,
            explored: false,
            proposed: false,
            blockers: vec![],
            not_before: later.then(|| Timestamp(mason_daemon::daemon::now_ms() + 86_400_000)),
        })
        .unwrap();
    a.effects
        .iter()
        .find_map(|e| match e {
            Effect::TaskCreated { task } => Some(*task),
            _ => None,
        })
        .unwrap()
}

#[test]
fn a_lift_of_every_named_test_cancels_a_queued_fix_task_with_the_commit() {
    let (s, d) = start();
    let a = commit(&s, "a");
    let b = commit(&s, "b");
    let t = file_fix(&d, &a, true);
    assert_eq!(state_of(&d, t), State::Queued);
    assert!(fix_moot::sweep(&d).is_empty(), "no green yet");
    green_at(&d, &b);
    assert_eq!(fix_moot::sweep(&d), vec![t.0]);
    assert_eq!(state_of(&d, t), State::Canceled);
    let row = d
        .store
        .interventions(0)
        .unwrap()
        .into_iter()
        .find(|i| i.kind == "fix_moot")
        .expect("logged");
    assert!(row.reason.contains(&b), "{}", row.reason);
    assert!(row.reason.contains("fixed on develop at"), "{}", row.reason);
}

#[test]
fn a_lift_while_the_fix_is_developing_adds_the_note_and_cancels_nothing() {
    let (s, d) = start();
    let a = commit(&s, "a");
    let b = commit(&s, "b");
    let t = file_fix(&d, &a, false);
    wait_state(&d, t, State::Developing, 30);
    green_at(&d, &b);
    assert_eq!(fix_moot::sweep(&d), vec![t.0]);
    let task = task_of(&d, t);
    assert_eq!(task.state, State::Developing);
    assert!(task.body.contains(&fix_moot::moot_line(&b)), "{}", task.body);
    let note = std::fs::read_to_string(d.task_dir(t).join("retry-note.txt")).unwrap();
    assert!(note.contains(&b), "{note}");
    // A second pass adds nothing.
    assert!(fix_moot::sweep(&d).is_empty());
}
