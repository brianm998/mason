// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 2077: a diagnosis does not recommend filing a ticket that already exists. An agent's
//! filing is compared with every live task of the project, whoever filed it; applying a card
//! whose `file_task` is a duplicate waits on the open task instead and still does the rest of the
//! option; the card marks such an option. Nothing here asserts a duration.

#![cfg(unix)]

use crate::support;
use mason_core::*;
use mason_daemon::diagcause;
use mason_daemon::diagnose;
use mason_daemon::proposals::{self, Filing};
use mason_daemon::Daemon;
use serde_json::json;
use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;
use support::*;

const TITLE: &str = "test-gui on GitHub macos-15: actool crashes in CompileAssetCatalogVariant";

fn world() -> (Scratch, Arc<Daemon>) {
    let s = Scratch::new("test -f hello.txt", happy_script());
    s.write_project(
        "scratch",
        "test -f hello.txt",
        "auto_retry = false\ndiagnose = false\n",
    );
    let hook = s.origin.join("hooks/pre-receive");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    std::fs::write(&hook, "#!/bin/sh\necho 'rejected' >&2\nexit 1\n").unwrap();
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    let d = s.start();
    (s, d)
}

/// An owner-filed task that is still open: no proposal row, and it is held by a blocker.
fn owner_ticket(d: &Arc<Daemon>) -> TaskId {
    let blocker = file_task_as(d, "Blocker", "never lands", false, TrustSource::Owner, true);
    let pid = d.project_id_by_name("scratch").unwrap();
    let a = d
        .emit(EventKind::TaskFiled {
            project: pid,
            title: format!("{TITLE} (run on macos-26)"),
            body: "actool crashes on macos-15.".into(),
            priority: Priority::Normal,
            trust: TrustSource::Owner,
            explored: false,
            proposed: false,
            blockers: vec![blocker],
            not_before: None,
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

fn filing(d: &Arc<Daemon>, from: Option<TaskId>) -> Filing {
    Filing {
        from_task: from,
        project: d.project_id_by_name("scratch").unwrap(),
        title: TITLE.into(),
        body: "actool crashes on macos-15.".into(),
        evidence: "crates/daemon/src/jobs.rs:1 the test-gui job crashes in actool".into(),
        blocks_task: false,
        explored: false,
        estimate: None,
        lookback: None,
    }
}

#[test]
fn an_agents_filing_is_refused_as_a_duplicate_of_an_owner_filed_task() {
    let (_s, d) = world();
    let failed = file_task(&d, "Some failing work");
    let open = owner_ticket(&d);
    let err = proposals::file(&d, &filing(&d, Some(failed))).unwrap_err();
    assert!(err.contains(&format!("duplicate of #{}", open.0)), "{err}");
    // Without a filing task the behaviour is unchanged: no proposal row, so nothing compared.
    assert!(proposals::file(&d, &filing(&d, None)).is_ok());
}

#[test]
fn applying_a_duplicate_file_task_waits_on_the_open_task_and_retries() {
    let (_s, d) = world();
    let t = file_task(&d, "Some failing work");
    wait_for("the failure", 180, || task_of(&d, t).state == State::Failed);
    let open = owner_ticket(&d);
    let args = json!({"action": "compound", "actions": [
        {"action": "file_task", "project": "scratch", "title": TITLE,
         "body": "actool crashes on macos-15.",
         "evidence": "crates/daemon/src/jobs.rs:1 the test-gui job crashes in actool"},
        {"action": "retry", "note": "try again"}]});
    let before = d.world().unwrap().tasks.len();
    let said = diagnose::apply_args(&d, t.0, "compound", &args, false).unwrap();
    assert!(
        said.contains(&format!("#{} already covers it", open.0)),
        "{said}"
    );
    assert!(said.contains("retried"), "{said}");
    assert!(
        said.contains(&format!("waits for #{} to land", open.0)),
        "{said}"
    );
    assert_eq!(d.world().unwrap().tasks.len(), before, "no task was filed");
}

#[test]
fn a_cause_card_waits_on_the_open_task_for_each_of_its_tasks() {
    let (_s, d) = world();
    let a = file_task(&d, "Some failing work");
    let b = file_task(&d, "Other failing work");
    wait_for("the failures", 180, || {
        [a, b]
            .iter()
            .all(|t| task_of(&d, *t).state == State::Failed)
    });
    let open = owner_ticket(&d);
    let stored = json!({"kind": "cause", "tasks": [a.0, b.0]}).to_string();
    d.store
        .add_diagnosis(a.0, "compound", &stored, "pending", 1, 0)
        .unwrap();
    let row = d.store.diagnoses(None).unwrap().remove(0);
    let args = json!({"actions": [
        {"action": "file_task", "project": "scratch", "title": TITLE,
         "body": "actool crashes on macos-15.",
         "evidence": "crates/daemon/src/jobs.rs:1 the test-gui job crashes in actool"}]});
    let before = d.world().unwrap().tasks.len();
    let said = diagcause::apply_all(&d, &row, &[a.0, b.0], "compound", &args, None).unwrap();
    assert!(
        said.contains(&format!("#{} already covers it", open.0)),
        "{said}"
    );
    assert_eq!(d.world().unwrap().tasks.len(), before, "no task was filed");
    let mut waiting: Vec<(u64, u64)> = d
        .store
        .diagnosis_waits()
        .unwrap()
        .into_iter()
        .map(|w| (w.0, w.1))
        .collect();
    waiting.sort();
    assert_eq!(waiting, [(a.0, open.0), (b.0, open.0)]);
}

#[test]
fn the_card_marks_a_file_task_that_duplicates_an_open_task() {
    let a = json!({"summary": "s", "options": [
        {"label": "File it", "recommended": true, "action": "file_task",
         "project": "scratch", "title": TITLE, "body": "actool crashes"},
        {"label": "Retry", "recommended": false, "action": "retry"}]});
    let open = vec![(
        2070,
        "scratch".to_string(),
        "test-gui and build-gui on GitHub: run on macos-26, since actool crashes on macos-15"
            .to_string(),
        "actool crashes".to_string(),
    )];
    let text = diagnose::card_text_with(1, 2, "ask", &a, &open);
    assert!(
        text.contains("File it (likely a duplicate of #2070)"),
        "{text}"
    );
    assert!(!text.contains("Retry (likely"), "{text}");
    let card = diagnose::build_card_with(2, 1, &a, &open).unwrap();
    assert!(card["options"][0]["label"]
        .as_str()
        .unwrap()
        .contains("(likely a duplicate of #2070)"));
    let plain = diagnose::card_text_with(1, 2, "ask", &a, &[]);
    assert!(!plain.contains("likely a duplicate"), "{plain}");
}
