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
    start_with("sleep 120")
}

/// A world whose develop round runs `develop` in its shell.
fn start_with(develop: &str) -> (Scratch, Arc<mason_daemon::Daemon>) {
    let slow = json!([{"sh": develop}]);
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
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "--allow-empty",
            "-qm",
            msg,
        ],
    );
    sh(&s.repo, &["rev-parse", "HEAD"]).trim().to_string()
}

fn green_at(d: &Arc<mason_daemon::Daemon>, base: &str) {
    let p = BaseProfile {
        names: vec![T.to_string()],
        executed: 1,
        ..Default::default()
    };
    d.store
        .put_baseline_profile(base, "unit", &p, 1_000)
        .unwrap();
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
    let marks = tempfile::tempdir().unwrap();
    let marker = marks.path().join("developing");
    let (s, d) = start_with(&format!("touch '{}' && sleep 120", marker.display()));
    let a = commit(&s, "a");
    let b = commit(&s, "b");
    let t = file_fix(&d, &a, false);
    wait_state(&d, t, State::Developing, 30);
    // A round takes the waiting note once, as it builds its prompt, which is after the task is
    // Developing: lift only once its turn runs, so this round cannot take the lift's note.
    wait_for("the develop round to start", 60, || marker.exists());
    green_at(&d, &b);
    assert_eq!(fix_moot::sweep(&d), vec![t.0]);
    let task = task_of(&d, t);
    assert_eq!(task.state, State::Developing);
    assert!(
        task.body.contains(&fix_moot::moot_line(&b)),
        "{}",
        task.body
    );
    let note = std::fs::read_to_string(d.task_dir(t).join("retry-note.txt")).unwrap();
    assert!(note.contains(&b), "{note}");
    // A second pass adds nothing.
    assert!(fix_moot::sweep(&d).is_empty());
}

const SCRIPT: &str = "scripts/exit/s1.sh";

/// Commit `msg` with the index as it is, push it to the base and return its hash.
fn land(s: &Scratch, msg: &str) -> String {
    let sha = commit(s, msg);
    sh(&s.repo, &["push", "-q", "origin", "HEAD:main"]);
    sha
}

fn land_script(s: &Scratch) -> String {
    std::fs::create_dir_all(s.repo.join("scripts/exit")).unwrap();
    std::fs::write(s.repo.join(SCRIPT), "exit 1\n").unwrap();
    sh(&s.repo, &["add", SCRIPT]);
    land(s, "add s1")
}

fn delete_script(s: &Scratch) -> String {
    sh(&s.repo, &["rm", "-q", SCRIPT]);
    land(s, "drop s1")
}

/// A fix task for the script `s1`, red at `base`.
fn file_script_fix(d: &Arc<mason_daemon::Daemon>, base: &str, later: bool) -> TaskId {
    let t = file_fix(d, base, later);
    let task = task_of(d, t);
    d.emit(EventKind::TrackerEdited {
        task: t,
        title: format!("s1 fails on {}", &base[..10]),
        body: fix_body(base).replace(T, "s1"),
        priority: task.priority,
    })
    .unwrap();
    t
}

/// A script fix whose agent committed `change`, held in the land step.
fn landing_script_fix(change: &str) -> (Scratch, Arc<mason_daemon::Daemon>, TaskId, String) {
    let develop = json!([
        {"sh": format!(
            "{change} && git add -A && git -c user.name=t -c user.email=t@t commit -qm fix"
        )},
        {"call": {"tool": "submit_change", "args": {"summary": "fixed s1", "head": "$HEAD"}}}
    ]);
    let s = Scratch::new(
        "true",
        json!({"steps": {"explore": [explore_turn()], "develop": [develop]}}),
    );
    let base = land_script(&s);
    let d = s.start();
    mason_daemon::attention::pause(&d, "", "landing", "brian", 3600).unwrap();
    let t = file_script_fix(&d, &base, false);
    wait_state(&d, t, State::Landing, 120);
    (s, d, t, base)
}

#[test]
fn a_fix_task_whose_script_develop_deleted_is_cancelled_while_landing() {
    let (s, d, t, _) = landing_script_fix(
        "echo 'exit 0' > scripts/exit/s1.sh && mkdir -p docs/stages && echo n > docs/stages/s1.md",
    );
    assert!(fix_moot::sweep(&d).is_empty(), "the script is still there");
    let gone = delete_script(&s);
    assert_eq!(fix_moot::sweep(&d), vec![t.0]);
    assert_eq!(state_of(&d, t), State::Canceled);
    let body = task_of(&d, t).body;
    assert!(
        body.contains(&fix_moot::deleted_line("s1", &gone)),
        "{body}"
    );
    let rows = d.store.interventions(0).unwrap();
    assert!(
        rows.iter()
            .any(|i| i.kind == "fix_moot" && i.reason.contains(&gone)),
        "{rows:?}"
    );
}

#[test]
fn a_fix_task_with_other_changes_is_told_and_not_cancelled() {
    let (s, d, t, _) = landing_script_fix("echo hello > hello.txt");
    let gone = delete_script(&s);
    assert_eq!(fix_moot::sweep(&d), vec![t.0]);
    let task = task_of(&d, t);
    assert_eq!(task.state, State::Landing);
    let line = fix_moot::deleted_line("s1", &gone);
    assert!(task.body.contains(&line), "{}", task.body);
    let note = std::fs::read_to_string(d.task_dir(t).join("retry-note.txt")).unwrap();
    assert!(note.contains(&gone), "{note}");
    assert!(fix_moot::sweep(&d).is_empty(), "told once");
}

#[test]
fn a_script_that_still_exists_settles_nothing() {
    let (s, d) = start();
    let a = land_script(&s);
    land(&s, "later");
    let t = file_script_fix(&d, &a, true);
    assert!(fix_moot::sweep(&d).is_empty());
    assert_eq!(state_of(&d, t), State::Queued);
    // Once it goes, the queued task is cancelled.
    delete_script(&s);
    assert_eq!(fix_moot::sweep(&d), vec![t.0]);
    assert_eq!(state_of(&d, t), State::Canceled);
}

/// A world whose explorer closes the task as `args` says. `before` lays out the base and gives
/// the arguments, so they can name its commits.
fn closing_world(
    before: impl FnOnce(&Scratch) -> serde_json::Value,
) -> (Scratch, Arc<mason_daemon::Daemon>) {
    let s = Scratch::new("true", json!({}));
    let args = before(&s);
    let close = json!([{"call": {"tool": "submit_close", "args": args}}]);
    std::fs::write(
        &s.script,
        json!({"steps": {"explore": [close]}}).to_string(),
    )
    .unwrap();
    let d = s.start();
    (s, d)
}

fn already_done(fixed_by: &str) -> serde_json::Value {
    json!({"kind": "already_done", "evidence": "fixed on the base", "fixed_by": fixed_by})
}

fn marked_body(red: &str) -> String {
    format!(
        "{}\n{}\n",
        fix_body(red),
        mason_daemon::redfix::mark_line(&mason_daemon::redfix::signature("unit", red))
    )
}

fn file_owned(d: &Arc<mason_daemon::Daemon>, body: &str) -> TaskId {
    file_task_as(d, "a red", body, false, TrustSource::Owner, false)
}

/// The pending close of a task that asked the owner, and its window in hours.
fn asked(d: &Arc<mason_daemon::Daemon>, t: TaskId) -> u64 {
    wait_state(d, t, State::NeedsAttention, 60);
    let c = d
        .store
        .explore_close(t.0)
        .unwrap()
        .expect("a pending close");
    (c.deadline_ms - c.at_ms) / 3_600_000
}

#[test]
fn an_explorers_close_naming_a_landed_fix_closes_without_a_card() {
    let mut commits = (String::new(), String::new());
    let (_s, d) = closing_world(|s| {
        commits = (land(s, "red"), land(s, "fix"));
        already_done(&commits.1)
    });
    let (red, fix) = commits;
    let t = file_owned(&d, &marked_body(&red));
    wait_state(&d, t, State::Landed, 120);
    assert_eq!(task_of(&d, t).landed, Some(LandedOutcome::ClosedNoChange));
    assert_eq!(d.store.explore_close(t.0).unwrap(), None);
    // The close is emitted, setting Landed, before its intervention row is written.
    wait_for("the fix_moot row", 120, || {
        let rows = d.store.interventions(0).unwrap();
        rows.iter()
            .any(|i| i.kind == "fix_moot" && i.reason.contains(&fix))
    });
    let rows = d.store.interventions(0).unwrap();
    assert!(
        rows.iter()
            .any(|i| i.kind == "fix_moot" && i.reason.contains(&fix)),
        "{rows:?}"
    );
}

#[test]
fn a_close_naming_a_commit_older_than_the_red_still_asks() {
    let mut red = String::new();
    let (_s, d) = closing_world(|s| {
        let old = land(s, "old");
        red = land(s, "red");
        already_done(&old)
    });
    let t = file_owned(&d, &marked_body(&red));
    assert_eq!(
        asked(&d, t),
        2,
        "a fix task of MASON's gets the short window"
    );
}

#[test]
fn a_close_of_the_owners_own_task_still_asks() {
    let (_s, d) = closing_world(|s| {
        land(s, "old");
        already_done(&land(s, "fix"))
    });
    let t = file_owned(&d, "Please add a button");
    assert_eq!(asked(&d, t), 24);
}

#[test]
fn a_close_of_an_agent_filed_task_naming_a_later_commit_on_its_files_closes_without_a_card() {
    let (_s, d) = closing_world(|s| {
        std::fs::create_dir_all(s.repo.join("src")).unwrap();
        std::fs::write(s.repo.join("src/button.rs"), "fn button() {}\n").unwrap();
        sh(&s.repo, &["add", "src/button.rs"]);
        // Dated after the filing below, whatever second the test runs in.
        let later = mason_daemon::daemon::now_ms() / 1000 + 3600;
        let out = std::process::Command::new("git")
            .current_dir(&s.repo)
            .env("GIT_COMMITTER_DATE", format!("@{later} +0000"))
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(["commit", "-qm", "add the button"])
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        sh(&s.repo, &["push", "-q", "origin", "HEAD:main"]);
        already_done(sh(&s.repo, &["rev-parse", "HEAD"]).trim())
    });
    let body = "Please add a button in `src/button.rs`.";
    let t = file_task_as(&d, "a button", body, false, TrustSource::OwnerAgent, false);
    wait_state(&d, t, State::Landed, 120);
    assert_eq!(task_of(&d, t).landed, Some(LandedOutcome::ClosedNoChange));
    assert_eq!(d.store.explore_close(t.0).unwrap(), None);
}

#[test]
fn a_duplicate_of_a_landed_task_closes_without_a_card() {
    let s = Scratch::new("true", happy_script());
    let d = s.start();
    let done = file_task(&d, "add hello");
    wait_state(&d, done, State::Landed, 120);
    let close = json!([{"call": {"tool": "submit_close", "args": {
        "kind": "duplicate", "duplicate_of": done.0, "evidence": "the same red"}}}]);
    std::fs::write(
        &s.script,
        json!({"steps": {"explore": [close]}}).to_string(),
    )
    .unwrap();
    let t = file_owned(&d, &marked_body("0123456789"));
    wait_state(&d, t, State::Landed, 60);
    assert_eq!(task_of(&d, t).landed, Some(LandedOutcome::ClosedNoChange));
}

/// Close a task with `body` (made from the red's commit), naming the landed fix.
fn closes_without_a_card(body: impl FnOnce(&str) -> String) {
    let mut commits = (String::new(), String::new());
    let (_s, d) = closing_world(|s| {
        commits = (land(s, "red"), land(s, "fix"));
        already_done(&commits.1)
    });
    let t = file_owned(&d, &body(&commits.0));
    wait_state(&d, t, State::Landed, 120);
    assert_eq!(task_of(&d, t).landed, Some(LandedOutcome::ClosedNoChange));
    assert_eq!(d.store.explore_close(t.0).unwrap(), None);
}

/// The body the scheduled CI run filed before the shared line.
fn scheduled_body(red: &str) -> String {
    format!(
        "These 1 tests and exit scripts failed.\n\n- `{T}`\n\nJobs:\n- `CI/unit`\n\n\
         Run: u\nCommit: {red}\nBranch: `main`\n\nFiled by the scheduled CI run `nightly`."
    )
}

fn coverage_body(red: &str) -> String {
    format!(
        "These exit scripts of scratch fail on `{red}`, in the coverage run.\n\n- `s1`\n\n\
         Filed from the exit-script coverage job (task 3745)."
    )
}

#[test]
fn a_close_of_a_scheduled_ci_task_naming_the_fix_closes_without_a_card() {
    closes_without_a_card(scheduled_body);
}

#[test]
fn a_close_of_a_coverage_job_task_naming_the_fix_closes_without_a_card() {
    closes_without_a_card(coverage_body);
}

/// The fix is in the commit the red was seen at, so `fixed_by` proves nothing; `runs` then
/// records test runs on the two later commits, and the close is filed for `scheduled_body`.
fn close_after_runs(
    runs: impl FnOnce(&Arc<mason_daemon::Daemon>, &str, &str),
) -> (Scratch, Arc<mason_daemon::Daemon>, TaskId) {
    let mut commits = (String::new(), String::new(), String::new());
    let (s, d) = closing_world(|s| {
        let fix = land(s, "fix");
        commits = (land(s, "red"), land(s, "green"), land(s, "later"));
        already_done(&fix)
    });
    let (red, green, later) = commits;
    runs(&d, &green, &later);
    let t = file_owned(&d, &scheduled_body(&red));
    (s, d, t)
}

#[test]
fn a_close_whose_tests_are_green_at_a_later_commit_closes_without_a_card() {
    let (_s, d, t) = close_after_runs(|d, green, _| green_at(d, green));
    wait_state(&d, t, State::Landed, 120);
    assert_eq!(task_of(&d, t).landed, Some(LandedOutcome::ClosedNoChange));
}

#[test]
fn a_close_whose_test_was_red_after_the_green_still_asks() {
    let (_s, d, t) = close_after_runs(|d, green, later| {
        green_at(d, green);
        let p = BaseProfile {
            names: vec![T.to_string()],
            failing: vec![T.to_string()],
            executed: 1,
            red: true,
            ..Default::default()
        };
        d.store
            .put_baseline_profile(later, "unit", &p, 2_000)
            .unwrap();
    });
    assert_eq!(asked(&d, t), 2);
}
