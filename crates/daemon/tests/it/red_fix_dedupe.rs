// SPDX-License-Identifier: GPL-3.0-or-later

//! Every route that files a fix for a red marks the task (`redfix`), and the same red does not
//! file twice: the base-fix filer joins the same check and first error, the CI watch one
//! workflow at one commit (gate and non-gate tickets apart).

use crate::support;
use mason_core::ci_watch::{Attached, RunRef};
use mason_core::*;
use mason_daemon::base_fix_once::{file_or_join, file_or_join_named};
use mason_daemon::base_red_once::{record_confirmed, Confirmed};
use mason_daemon::base_verdict::{Red, State as VerdictState, Verdict};
use mason_daemon::basecheck::{record_red, Fix, Seen};
use mason_daemon::incident::{self, Status};
use mason_daemon::redfix;
use serde_json::json;
use std::collections::BTreeMap;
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

fn marked(d: &Arc<mason_daemon::Daemon>) -> Vec<Task> {
    let mut v: Vec<Task> = d
        .world()
        .unwrap()
        .tasks
        .values()
        .filter(|t| redfix::signature_of(&t.body).is_some())
        .cloned()
        .collect();
    v.sort_by_key(|t| t.id.0);
    v
}

fn red(
    d: &Arc<mason_daemon::Daemon>,
    step: &str,
    base: &str,
    tests: &[&str],
) -> Vec<(String, Option<Fix>)> {
    let pid = d.project_id_by_name("scratch").unwrap();
    let seen = Seen {
        project: pid,
        project_name: "scratch",
        task: 0,
        step,
        base,
        cmd: "cargo test",
        log_tail: "tail",
        run: None,
        follows: None,
    };
    let t: Vec<String> = tests.iter().map(|s| s.to_string()).collect();
    record_red(d, step, &seen, &t)
}

#[test]
fn a_base_check_red_files_one_marked_task_that_names_its_test() {
    let (_s, d) = start();
    let base = "d2223816aeffff";
    let out = red(&d, "exit-scripts", base, &["s02"]);
    let tasks = marked(&d);
    assert_eq!(
        tasks.len(),
        1,
        "{:?}",
        tasks.iter().map(|t| &t.title).collect::<Vec<_>>()
    );
    let t = &tasks[0];
    assert!(redfix::is_red_fix(t));
    assert_eq!(
        redfix::signature_of(&t.body),
        Some("exit-scripts@d2223816ae")
    );
    assert!(t.body.contains("\n- `s02`\n"), "s02 listed: {}", t.body);
    assert!(out.iter().all(|(_, f)| *f == Some(Fix::Task(t.id.0))));
    // The same test red again at the base is named by that task: nothing new is filed.
    red(&d, "exit-scripts", base, &["s02"]);
    assert_eq!(marked(&d).len(), 1, "a listed test files nothing");
    // Another base is its own red.
    red(&d, "exit-scripts", "eeeeeeeeeeeeee", &["s99"]);
    assert_eq!(marked(&d).len(), 2);
}

#[test]
fn the_base_fix_filer_marks_its_task_and_joins_the_same_red() {
    let (_s, d) = start();
    let pid = d.project_id_by_name("scratch").unwrap();
    let a = file_or_join(
        &d,
        pid,
        "lint",
        "first error",
        "aaaaaaaaaaaaaa",
        1,
        "batch #1",
        "body",
    );
    // The same check and first error, met by another batch, is the same red.
    let b = file_or_join(
        &d,
        pid,
        "lint",
        "first error",
        "aaaaaaaaaaaaaa",
        2,
        "batch #2",
        "body",
    );
    assert!(a.is_some());
    assert_eq!(a, b);
    let t = marked(&d);
    assert_eq!(t.len(), 1);
    assert_eq!(redfix::signature_of(&t[0].body), Some("lint@aaaaaaaaaa"));
    assert!(t[0].body.contains("batch #2"));
    assert_eq!(t[0].priority, Priority::Urgent);
    // Another first error of the check is another cause (the known-red ceiling counts causes):
    // its own task, marked too.
    let c = file_or_join(
        &d,
        pid,
        "lint",
        "second error",
        "aaaaaaaaaaaaaa",
        3,
        "batch #3",
        "body",
    );
    assert_ne!(c, a);
    assert_eq!(marked(&d).len(), 2);
}

fn ci_ticket(d: &Arc<mason_daemon::Daemon>, body: &str) -> u64 {
    d.emit(EventKind::TaskFiled {
        project: d.project_id_by_name("scratch").unwrap(),
        title: "CI/test red on develop".into(),
        body: body.into(),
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
    .unwrap()
}

#[test]
fn a_ci_ticket_is_found_by_workflow_and_commit() {
    let (_s, d) = start();
    let pid = d.project_id_by_name("scratch").unwrap();
    let id = ci_ticket(&d, "x\n\nci-red: ci@0123456789\n");
    let find =
        |sig: &str, gate: bool| mason_daemon::ci_watch::task_of_signature(&d, pid, sig, gate);
    assert_eq!(find("ci@0123456789", false), Some(id));
    assert_eq!(find("ci@9999999999", false), None);
    let marked_id = ci_ticket(
        &d,
        &format!("x\n\n{}\n", redfix::mark_line("gate@0123456789")),
    );
    assert_eq!(find("gate@0123456789", true), Some(marked_id));
    // A gate job and a non-gate job of one workflow at one commit keep separate tickets.
    assert_eq!(find("ci@0123456789", true), None);
    assert_eq!(find("gate@0123456789", false), None);
}

#[test]
fn a_gate_job_joining_a_plain_ci_ticket_makes_it_a_red_fix() {
    let (_s, d) = start();
    let pid = d.project_id_by_name("scratch").unwrap();
    let url = "https://github.com/o/r/actions/runs/5";
    let id = ci_ticket(
        &d,
        &format!("`ci/test` is red.\n\nRun: {url}\nCommit: 0123456789abc\n\nFound by the base-branch CI watch.\n"),
    );
    assert!(!redfix::is_red_fix(&d.world().unwrap().tasks[&TaskId(id)]));
    let a = Attached {
        ticket: 0,
        workflow: "ci".into(),
        job: "gate".into(),
        urgent: true,
        at: RunRef {
            run: 5,
            job: 9,
            sha: "0123456789abc".into(),
            url: url.into(),
            at_ms: 0,
        },
        signatures: vec![],
    };
    assert_eq!(mason_daemon::ci_watch::attach_to_run(&d, pid, &a), Some(id));
    let w = d.world().unwrap();
    let t = &w.tasks[&TaskId(id)];
    assert!(redfix::is_red_fix(t));
    assert_eq!(t.priority, Priority::Urgent);
    assert_eq!(redfix::signature_of(&t.body), Some("ci@0123456789"));
}

// ---- one incident per break of the base (task 4320) -------------------------------------------

/// A world whose tasks stay queued, so a test can move them.
fn held() -> (Scratch, Arc<mason_daemon::Daemon>) {
    let (s, d) = start();
    mason_daemon::attention::pause(&d, "", "claims", "test", 3600).unwrap();
    (s, d)
}

fn pid(d: &Arc<mason_daemon::Daemon>) -> ProjectId {
    d.project_id_by_name("scratch").unwrap()
}

fn named(d: &Arc<mason_daemon::Daemon>, check: &str, error: &str, at: &str, test: &str) -> u64 {
    file_or_join_named(
        d,
        pid(d),
        check,
        &[test.to_string()],
        error,
        at,
        1,
        "batch #1",
        "body",
    )
    .unwrap()
}

const BASE: &str = "d2223816aeffff";

#[test]
fn one_break_seen_by_three_routes_files_one_task() {
    let (_s, d) = held();
    let first = red(&d, "regression", BASE, &["census::rows"]);
    let n = match first[0].1 {
        Some(Fix::Task(n)) => n,
        ref f => panic!("{f:?}"),
    };
    // The same test in another suite, at a later commit, met by a landing's filer.
    assert_eq!(
        named(&d, "lint", "no row for X", "eeeeeeeeeeeeee", "census::rows"),
        n
    );
    // And confirmed by a landing base check, with a second name of the same break.
    let failing: BTreeMap<String, Vec<String>> = [(
        "cargo-workspace".to_string(),
        vec!["census::rows".to_string(), "census::more".to_string()],
    )]
    .into();
    assert!(record_confirmed(
        &d,
        pid(&d),
        &Confirmed {
            failing: &failing,
            members: &[],
            tip: "ffffffffffffff",
            reason: "red at the tip",
            body: "body",
            covering: None,
        },
    ));
    let t = marked(&d);
    assert_eq!(
        t.len(),
        1,
        "{:?}",
        t.iter().map(|t| &t.title).collect::<Vec<_>>()
    );
    assert!(t[0].body.contains("\n- `census::more`"), "{}", t[0].body);
    let checks = redfix::checks_of([t[0].body.as_str()]);
    assert!(checks.iter().any(|c| c == "cargo-workspace"), "{checks:?}");
    let open = incident::open_of(&d, "scratch");
    assert_eq!(open.len(), 1, "{open:?}");
    assert_eq!(open[0].names, ["census::rows", "census::more"]);
    assert_eq!(open[0].first_bad, BASE);
    assert_eq!(open[0].fix, Some(n));
}

#[test]
fn two_causes_at_one_commit_stay_two_incidents() {
    let (_s, d) = held();
    let a = named(&d, "lint", "assertion failed", BASE, "one::a");
    // The same commit and a line every red of its kind shows: still its own cause.
    let b = named(&d, "tests", "assertion failed", BASE, "two::b");
    assert_ne!(a, b);
    assert_eq!(marked(&d).len(), 2);
    assert_eq!(incident::open_of(&d, "scratch").len(), 2);
}

#[test]
fn a_red_already_fixed_on_the_tip_files_nothing() {
    let (s, d) = held();
    let rev = || {
        sh(&s.repo, &["rev-parse", "origin/main"])
            .trim()
            .to_string()
    };
    let old = rev();
    s.push_files(&[("fixed.txt", "x\n")], "the fix");
    sh(&s.repo, &["fetch", "-q", "origin"]);
    let tip = rev();
    assert_ne!(old, tip);
    d.store
        .put_base_verdict(&mason_store::BaseVerdictRow {
            project: "scratch".into(),
            sha: tip.clone(),
            state: "green".into(),
            body: "{}".into(),
            checking: false,
            at_ms: 1,
        })
        .unwrap();
    let out = red(&d, "regression", &old, &["census::rows"]);
    assert_eq!(out[0].1, None);
    assert!(marked(&d).is_empty());
    assert!(incident::open_of(&d, "scratch").is_empty());
    // Seen at the tip itself, it is filed.
    red(&d, "regression", &tip, &["census::other"]);
    assert_eq!(marked(&d).len(), 1);
}

fn verdict(state: VerdictState, sha: &str, reds: &[&str]) -> Verdict {
    Verdict {
        sha: sha.into(),
        state,
        reds: reds
            .iter()
            .map(|t| Red {
                suite: "regression".into(),
                test: t.to_string(),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    }
}

#[test]
fn an_incident_closes_only_when_the_tip_proves_every_name() {
    let (s, d) = held();
    let tip = sh(&s.repo, &["rev-parse", "origin/main"])
        .trim()
        .to_string();
    let n = named(&d, "lint", "no row for X", &tip, "census::rows");
    assert_eq!(named(&d, "lint", "no row for X", &tip, "census::more"), n);
    let open = |d: &Arc<mason_daemon::Daemon>| incident::open_of(d, "scratch");
    incident::on_verdict(
        &d,
        pid(&d),
        &verdict(VerdictState::Red, &tip, &["census::more"]),
    );
    incident::on_verdict(&d, pid(&d), &verdict(VerdictState::Untested, &tip, &[]));
    assert_eq!(open(&d).len(), 1);
    // A green tip with one of the names still known red proves only the other.
    d.store
        .ledger_seen_red_with(
            "regression",
            "census::more",
            "base",
            &tip,
            mason_daemon::daemon::now_ms(),
            "",
            "scratch",
            u64::MAX / 4,
        )
        .unwrap();
    incident::on_verdict(&d, pid(&d), &verdict(VerdictState::Green, &tip, &[]));
    assert_eq!(open(&d).len(), 1);
    d.store
        .ledger_lift("regression", &["census::more".to_string()])
        .unwrap();
    incident::on_verdict(&d, pid(&d), &verdict(VerdictState::Green, &tip, &[]));
    assert!(open(&d).is_empty());
    let all = incident::all_of(&d, "scratch");
    assert_eq!(all[0].state, Status::Closed);
    assert_eq!(all[0].closed_by, tip);
}

#[test]
fn a_name_still_red_after_the_fix_reopens_the_incident() {
    let (_s, d) = held();
    let n = named(&d, "lint", "no row for X", BASE, "census::rows");
    let t = TaskId(n);
    let def = d.current_def(pid(&d));
    d.emit(EventKind::Admitted {
        task: t,
        entry: Some(Entry {
            def: def.hash.clone(),
            step: "land".into(),
            state: State::Landing,
            route: Route::Explore,
        }),
    })
    .unwrap();
    d.emit(EventKind::StepSucceeded {
        task: t,
        next: Some(Next {
            step: String::new(),
            state: State::Landed,
        }),
    })
    .unwrap();
    let open = incident::open_of(&d, "scratch");
    assert_eq!(open[0].state, Status::FixLanded, "{open:?}");
    assert_eq!(named(&d, "lint", "no row for X", BASE, "census::rows"), n);
    assert_eq!(marked(&d).len(), 1, "no second task");
    assert_ne!(d.world().unwrap().tasks[&t].state, State::Landed);
    let open = incident::open_of(&d, "scratch");
    assert_eq!((open.len(), open[0].state), (1, Status::Open));
}
