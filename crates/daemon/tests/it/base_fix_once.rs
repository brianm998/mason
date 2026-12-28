// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 3117: one base-fix task per red signature, one task per red CI run, and a docs-only fix
//! that runs the red lint and no cargo tests.

use crate::support;
use mason_core::ci_watch::{Attached, RunRef};
use mason_core::*;
use mason_daemon::base_fix_once::{docs_only_fix, file_or_join};
use mason_daemon::ci_watch::{attach_to_run, task_of_run};
use serde_json::json;
use std::sync::Arc;
use support::*;

fn start() -> (Scratch, Arc<mason_daemon::Daemon>) {
    // Filed tasks stop at a question, so none ends while the test looks.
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

#[test]
fn two_batches_with_the_same_lint_red_file_one_fix_task() {
    let (_s, d) = start();
    let pid = d.project_id_by_name("scratch").unwrap();
    let error = "docs/stages/s3139.md has no line starting 'Summary: '";
    let a = file_or_join(
        &d,
        pid,
        "lint",
        error,
        "aaaaaaaaaaaaaa",
        1807,
        "batch #1807",
        "body a",
    );
    let b = file_or_join(
        &d,
        pid,
        "lint",
        error,
        "bbbbbbbbbbbbbb",
        1808,
        "batch #1808",
        "body b",
    );
    assert!(a.is_some());
    assert_eq!(a, b, "the second batch joined the first one's task");
    let tasks: Vec<Task> = d
        .world()
        .unwrap()
        .tasks
        .values()
        .filter(|t| t.title.contains("lint"))
        .cloned()
        .collect();
    assert_eq!(tasks.len(), 1);
    assert!(tasks[0].body.contains("batch #1808"), "{}", tasks[0].body);
    // Another error of the same check is its own task.
    let c = file_or_join(
        &d,
        pid,
        "lint",
        "other.md has no title",
        "cccccccccccccc",
        1809,
        "x",
        "c",
    );
    assert_ne!(c, a);
}

#[test]
fn a_red_ci_run_with_several_failing_jobs_files_one_task() {
    let (_s, d) = start();
    let pid = d.project_id_by_name("scratch").unwrap();
    let url = "https://github.com/o/r/actions/runs/77";
    let body = format!(
        "`ci/test (1)` is red on `develop`: it was red.\n\nRun: {url}\nCommit: abc\n\nFound by the base-branch CI watch."
    );
    let first = d
        .emit(EventKind::TaskFiled {
            project: pid,
            title: "ci/test (1) red on develop".into(),
            body,
            priority: Priority::Normal,
            trust: TrustSource::Owner,
            explored: false,
            proposed: false,
            blockers: vec![],
            not_before: None,
        })
        .unwrap()
        .effects
        .iter()
        .find_map(|e| match e {
            Effect::TaskCreated { task } => Some(task.0),
            _ => None,
        })
        .unwrap();
    assert_eq!(task_of_run(&d, pid, url), Some(first));
    let before = d.world().unwrap().tasks.len();
    for (n, job) in [(11, "test (2)"), (12, "test (3)"), (13, "test (4)")] {
        let a = Attached {
            ticket: 0,
            workflow: "ci".into(),
            job: job.into(),
            urgent: false,
            at: RunRef {
                run: 77,
                job: n,
                sha: "abc".into(),
                url: url.into(),
                at_ms: 0,
            },
            signatures: vec![],
        };
        assert_eq!(attach_to_run(&d, pid, &a), Some(first));
    }
    let w = d.world().unwrap();
    assert_eq!(
        w.tasks.len(),
        before,
        "no task was filed for the other jobs"
    );
    let body = &w.tasks[&TaskId(first)].body;
    for job in ["test (2)", "test (3)", "test (4)"] {
        assert!(body.contains(job), "{job} listed: {body}");
    }
    // A run with no ticket yet is not matched.
    assert_eq!(
        task_of_run(&d, pid, "https://github.com/o/r/actions/runs/78"),
        None
    );
}

#[test]
fn a_docs_only_fix_task_runs_the_red_lint_and_no_cargo_tests() {
    let p = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let title =
        "`lint` is red on 64e09f97c6: docs/stages/s3139.md has no line starting 'Summary: '";
    // The fix changes only docs: the cargo suite is not run, the lint (the red check) is.
    assert!(docs_only_fix(
        title,
        &p(&["docs/stages/s3139.md", "docs/decisions/1-x.md"])
    ));
    // Code in the change, or no change read: the cargo suite keeps its pick.
    assert!(!docs_only_fix(
        title,
        &p(&["docs/a.md", "crates/daemon/src/x.rs"])
    ));
    assert!(!docs_only_fix(title, &[]));
    // An ordinary task that changes docs is not a fix task.
    assert!(!docs_only_fix(
        "Add a page about retries",
        &p(&["docs/a.md"])
    ));
}
