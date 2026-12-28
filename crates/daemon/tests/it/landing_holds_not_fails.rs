// SPDX-License-Identifier: GPL-3.0-or-later

//! Decision 3127: what the environment or the base's files do is never charged to a task, and a
//! semantic finding no longer decides by itself.
//!
//! - A pre-queue audit or a batch's lint that ends with no result for an environment reason
//!   leaves the task waiting in landing with a condition; it is not failed or sent back.
//! - A base `landing.toml` this build refuses: the last configuration it accepted keeps the queue
//!   moving, and with none the tasks hold; a condition names the key either way.
//! - A semantic finding is recorded and the task stays in the queue: a batch that builds green
//!   lands it (with a note), one that does not build sends that task back with the finding.
//!
//! Real git, the real coordinator; state is polled, never timed.

use crate::support;
use mason_core::State;
use support::lw::*;
use support::*;

const BASE_STRUCT: &str = "pub struct Task {\n    pub id: u64,\n}\n";
const BASE_USE: &str = "fn make() -> Task {\n    Task {\n        id: 1,\n    }\n}\n";
const FIELD: &str = "pub struct Task {\n    pub id: u64,\n    pub approved_text: String,\n}\n";

const GOOD: &str = "window = \"1s\"\nmax_size = 2\n";
const BAD: &str = "window = \"1s\"\n[on_red]\nladder = [\"pray\"]\n";

fn alert(w: &W, key: &str) -> Option<String> {
    w.d.landing()
        .attention()
        .into_iter()
        .find(|(k, _, _)| k.ends_with(&format!(":{key}")))
        .map(|(_, _, text)| text)
}

fn repo_of(w: &W) -> std::path::PathBuf {
    let pid = w.d.project_id_by_name("scratch").unwrap();
    w.d.project(pid).unwrap().path.clone()
}

/// Whether the base's `src/task.rs` has the field this change adds.
fn field_on_main(w: &W) -> bool {
    sh(&w.s.origin, &["show", "main:src/task.rs"]).contains("approved_text")
}

fn batch_notes(w: &W) -> Vec<String> {
    w.d.store
        .batches(Some("scratch"), 20)
        .unwrap()
        .iter()
        .map(|b| b.note.clone())
        .collect()
}

#[test]
fn an_audit_that_ends_without_a_result_leaves_the_task_waiting_with_a_condition() {
    let w = world(GOOD, &[]);
    let repo = repo_of(&w);
    mason_daemon::landing::inject_failure(
        &repo,
        "audit",
        Some("auditing the task's merges with the base: the step was superseded while waiting"),
    );
    let t = w.task("audited", &[("x/a.txt", "1")]);
    wait_for("the condition", 120, || {
        alert(&w, "environment-wait").is_some()
    });
    assert!(
        alert(&w, "environment-wait").unwrap().contains("auditing"),
        "{:?}",
        alert(&w, "environment-wait")
    );
    assert_eq!(state_of(&w.d, t), State::Landing);
    assert!(w.sent_back(t).is_none());
    // The environment recovers: the same task lands, having been charged nothing.
    mason_daemon::landing::inject_failure(&repo, "audit", None);
    wait_for("the task to land", 120, || w.landed(t));
    assert!(w.sent_back(t).is_none());
    assert!(w.d.world().unwrap().tasks[&t].failure.is_none());
    assert!(alert(&w, "environment-wait").is_none());
}

#[test]
fn a_lint_with_no_result_holds_the_batch_and_its_tasks_wait() {
    let w = world(
        &format!("{GOOD}[[tier]]\nname = \"lint\"\nsuites = [\"lint\"]\n"),
        &[],
    );
    let repo = repo_of(&w);
    mason_daemon::landing::inject_failure(
        &repo,
        "lint",
        Some("no result (infrastructure): no GitHub runner could take the check"),
    );
    let t = w.task("linted", &[("x/l.txt", "1")]);
    wait_for("the condition", 120, || {
        alert(&w, "environment-hold").is_some()
    });
    let text = alert(&w, "environment-hold").unwrap();
    assert!(text.contains("no GitHub runner could take"), "{text}");
    assert_ne!(state_of(&w.d, t), State::Failed);
    assert!(w.sent_back(t).is_none());
    // The condition is raised before the batch's note is stored.
    let noted = || {
        batch_notes(&w)
            .iter()
            .any(|n| n.contains("waiting for the environment"))
    };
    wait_for("the batch note", 60, noted);
    assert!(noted(), "{:?}", batch_notes(&w));
    mason_daemon::landing::inject_failure(&repo, "lint", None);
    wait_for("the task to land", 180, || w.landed(t));
    assert!(w.sent_back(t).is_none());
    wait_for("the condition to clear", 60, || {
        alert(&w, "environment-hold").is_none()
    });
}

#[test]
fn a_refused_base_config_uses_the_last_accepted_one_and_names_the_key() {
    let w = world(GOOD, &[]);
    let first = w.task("before", &[("x/one.txt", "1")]);
    wait_for("the first task to land", 120, || w.landed(first));
    w.s.push_files(
        &[(".mason/landing.toml", BAD)],
        "a config this build refuses",
    );
    sh(&w.s.repo, &["fetch", "-q", "origin"]);
    let second = w.task("after", &[("x/two.txt", "2")]);
    wait_for("the second task to land", 180, || w.landed(second));
    assert!(w.d.world().unwrap().tasks[&second].failure.is_none());
    let text = alert(&w, "config-refused").expect("a condition names the refusal");
    assert!(
        text.contains("unknown rung") && text.contains("pray"),
        "{text}"
    );
    assert!(text.contains("last configuration"), "{text}");
}

#[test]
fn a_refused_base_config_with_none_accepted_before_holds_the_tasks_until_it_reads() {
    let w = world(BAD, &[]);
    let t = w.task("waits", &[("x/w.txt", "1")]);
    wait_for("the condition", 120, || {
        alert(&w, "config-refused").is_some()
    });
    let text = alert(&w, "config-refused").unwrap();
    assert!(
        text.contains("unknown rung") && text.contains("pray"),
        "{text}"
    );
    assert_eq!(state_of(&w.d, t), State::Landing);
    assert!(w.d.world().unwrap().tasks[&t].failure.is_none());
    assert!(!w.landed(t));
    // The file is fixed on the base: the same task lands.
    w.s.push_files(&[(".mason/landing.toml", GOOD)], "fix the config");
    sh(&w.s.repo, &["fetch", "-q", "origin"]);
    wait_for("the task to land", 180, || w.landed(t));
    wait_for("the condition to clear", 60, || {
        alert(&w, "config-refused").is_none()
    });
}

fn semantic_world(files: &[(&str, &str)], built: bool) -> W {
    let mut base = vec![("src/task.rs", BASE_STRUCT), ("src/make.rs", BASE_USE)];
    base.extend_from_slice(files);
    if built {
        world_built("window = \"2s\"\n", &base)
    } else {
        world("window = \"2s\"\n", &base)
    }
}

#[test]
fn a_semantic_finding_whose_batch_builds_green_lands_with_a_note() {
    let w = semantic_world(&[], true);
    let t = w.task("adds a field", &[("src/task.rs", FIELD)]);
    wait_for("the task to land", 240, || w.landed(t));
    assert!(w.sent_back(t).is_none(), "{:?}", w.sent_back(t));
    assert!(field_on_main(&w));
    let notes = batch_notes(&w);
    assert!(
        notes.iter().any(
            |n| n.contains("semantic finding not confirmed by the build")
                && n.contains("approved_text")
        ),
        "{notes:?}"
    );
}

#[test]
fn a_semantic_finding_whose_batch_does_not_build_sends_that_task_back_with_it() {
    let w = semantic_world(&[], true);
    let t = w.task(
        "adds a field and does not build",
        &[("src/task.rs", FIELD), ("a/red.build.alpha", "x")],
    );
    wait_for("the task to go back", 240, || w.sent_back(t).is_some());
    let why = w.sent_back(t).unwrap();
    assert!(why.contains("breaks code on the base"), "{why}");
    assert!(why.contains("approved_text"), "{why}");
    assert!(
        !field_on_main(&w),
        "a batch that does not build must not land"
    );
    assert_ne!(state_of(&w.d, t), State::Failed);
}
