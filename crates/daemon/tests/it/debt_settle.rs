// SPDX-License-Identifier: GPL-3.0-or-later

//! #2359: skip debts settle from the landing batch's whole run and from a red that is not the
//! task's, and stop being retried after repeated reds on the same tests. Fixture store, no
//! suite runs; nothing here waits for time to pass.

use crate::support;
use mason_core::*;
use mason_daemon::suites;
use mason_daemon::Daemon;
use mason_landing::git;
use serde_json::json;
use std::sync::Arc;
use support::*;

const DEF: &str = r#"schema = 1
start = "develop"

[resource.compile]
count = 1

[step.develop]
type = "agent"
category = "developing"
next = "test"

[step.test]
type = "test"
category = "testing"
suites = ["checks"]
uses = { compile = 1 }
on_red = "develop"
max_rounds = 4
next = "land"

[step.land]
type = "landing"
category = "landing"

[suite.checks]
command = "sh checks.sh"
parser = "tap"
min_tests = 1
level = "unit"
"#;

const WHOLE: &str = "full|checks|fast=false|narrow=whole";

fn world() -> (Scratch, Arc<Daemon>) {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project("scratch", "true", "");
    s.push_files(
        &[
            (".mason/mason.toml", DEF),
            ("checks.sh", "echo 1..1\necho 'ok 1 - a'\n"),
        ],
        "setup",
    );
    let d = s.start_with(|c| {
        c.debt_interval = std::time::Duration::ZERO;
        c.debt_red_backoff = std::time::Duration::from_secs(3600);
    });
    mason_daemon::attention::pause(&d, "", "claims", "test", 3600).unwrap();
    (s, d)
}

fn tip(d: &Arc<Daemon>) -> String {
    let p = d.project(d.project_id_by_name("scratch").unwrap()).unwrap();
    crate::support::tip_of(&p.path, &p.base_ref())
}

/// An open `suite:checks` debt of task `task`, landed at the base tip.
fn landed_debt(d: &Arc<Daemon>, task: u64) -> u64 {
    let id = d
        .store
        .add_debt(
            task,
            "scratch",
            "suite:checks",
            "skipped",
            "brian",
            false,
            0,
        )
        .unwrap();
    d.store.set_debt_landed(id, &tip(d)).unwrap();
    id
}

fn row(d: &Arc<Daemon>, id: u64) -> mason_store::DebtRow {
    d.store
        .debts(None, false)
        .unwrap()
        .into_iter()
        .find(|r| r.id == id)
        .unwrap()
}

fn now() -> u64 {
    mason_daemon::daemon::now_ms()
}

fn tests(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

#[test]
fn a_debt_whose_landing_batch_ran_the_suite_whole_and_green_settles() {
    let (_s, d) = world();
    let id = landed_debt(&d, 101);
    assert_eq!(suites::settle_debts(&d), 0);
    // A green whole run over a different head proves nothing for this task.
    d.store
        .put_batch_run("scratch", "b", "101@other", WHOLE, true, "{}", now())
        .unwrap();
    assert_eq!(suites::settle_debts(&d), 0);
    let key = format!("101@{}", tip(&d));
    d.store
        .put_batch_run("scratch", "b", &key, WHOLE, true, "{}", now())
        .unwrap();
    assert_eq!(suites::settle_debts(&d), 1);
    let r = row(&d, id);
    assert_eq!(r.status, "paid");
    assert!(
        r.how.contains("landing batch") && r.how.contains("ran it whole"),
        "{}",
        r.how
    );
}

#[test]
fn a_batch_that_was_stopped_or_split_for_the_suite_settles_nothing() {
    let (_s, d) = world();
    let id = landed_debt(&d, 101);
    let key = format!("101@{}", tip(&d));
    let stopped = json!({"notes": ["checks: skipped by the owner (debt #9)"]}).to_string();
    d.store
        .put_batch_run("scratch", "b", &key, WHOLE, true, &stopped, now())
        .unwrap();
    d.store
        .put_batch_run("scratch", "b", &key, "split|alone=None", true, "{}", now())
        .unwrap();
    d.store
        .put_batch_run("scratch", "b2", &key, WHOLE, false, "{}", now())
        .unwrap();
    assert_eq!(suites::settle_debts(&d), 0);
    assert_eq!(row(&d, id).status, "open");
}

#[test]
fn a_red_only_on_a_known_red_settles() {
    let (_s, d) = world();
    let id = landed_debt(&d, 102);
    d.store
        .put_suite_red(
            "scratch",
            "checks",
            &tip(&d),
            &tests(&["suite::known_flaky"]),
            now(),
        )
        .unwrap();
    assert_eq!(suites::settle_debts(&d), 0, "not known red yet");
    d.store
        .put_quarantine(
            "checks",
            "suite::known_flaky",
            "owner",
            now() + 86_400_000,
            "fix",
            now(),
        )
        .unwrap();
    assert_eq!(suites::settle_debts(&d), 1);
    let r = row(&d, id);
    assert_eq!(r.status, "paid");
    assert!(r.how.starts_with("red only on base reds"), "{}", r.how);
}

#[test]
fn a_red_on_a_test_the_task_touched_stays_open_however_often_it_repeats() {
    let (_s, d) = world();
    let id = landed_debt(&d, 103);
    // `echo` is a line of the file the landing commit added.
    let red = tests(&["checks::echo"]);
    d.store
        .put_suite_red("scratch", "checks", &tip(&d), &red, now())
        .unwrap();
    for _ in 0..4 {
        d.store.debt_red_run(id, now(), &red).unwrap();
    }
    assert_eq!(suites::settle_debts(&d), 0);
    assert_eq!(row(&d, id).status, "open");
}

#[test]
fn a_red_outside_the_task_settles_only_after_it_repeats() {
    let (_s, d) = world();
    let id = landed_debt(&d, 104);
    let red = tests(&["other::unrelated_thing"]);
    d.store
        .put_suite_red("scratch", "checks", &tip(&d), &red, now())
        .unwrap();
    d.store.debt_red_run(id, now(), &red).unwrap();
    assert_eq!(suites::settle_debts(&d), 0, "one red run is not enough");
    d.store.debt_red_run(id, now(), &red).unwrap();
    assert_eq!(suites::settle_debts(&d), 1);
    assert!(
        row(&d, id).how.contains("outside the task"),
        "{}",
        row(&d, id).how
    );
}

#[test]
fn a_red_that_names_no_test_never_settles() {
    let (_s, d) = world();
    let id = landed_debt(&d, 105);
    d.store
        .put_suite_red("scratch", "checks", &tip(&d), &[], now())
        .unwrap();
    d.store.debt_red_run(id, now(), &[]).unwrap();
    d.store.debt_red_run(id, now(), &[]).unwrap();
    assert_eq!(suites::settle_debts(&d), 0);
}

#[test]
fn three_reds_on_the_same_tests_stop_the_retries_and_raise_one_line() {
    let (_s, d) = world();
    let a = landed_debt(&d, 106);
    let b = landed_debt(&d, 107);
    let same = tests(&["x::one", "x::two"]);
    suites::mark_tried_covering(&d, "scratch", "checks", &same);
    suites::mark_tried_covering(&d, "scratch", "checks", &tests(&["x::two", "x::one"]));
    assert_eq!(row(&d, a).red_streak, 2);
    assert_eq!(row(&d, a).stuck_at, 0);
    assert!(suites::stuck_debts_text(&d).is_none());
    // A different set of tests starts the count again.
    suites::mark_tried_covering(&d, "scratch", "checks", &tests(&["x::three"]));
    assert_eq!(row(&d, a).red_streak, 1);
    for _ in 0..2 {
        suites::mark_tried_covering(&d, "scratch", "checks", &tests(&["x::three"]));
    }
    for id in [a, b] {
        assert_eq!(row(&d, id).red_streak, 3);
        assert!(row(&d, id).stuck_at > 0);
    }
    // Nothing is picked for a stopped debt, and one attention line names them and the test.
    assert_eq!(suites::next_due_debt(&d), None);
    let text = suites::stuck_debts_text(&d).unwrap();
    assert!(
        text.contains(&format!("#{a}")) && text.contains(&format!("#{b}")),
        "{text}"
    );
    assert!(text.contains("x::three"), "{text}");
    let alerts = mason_daemon::attention::alerts_now(&d);
    assert_eq!(alerts.iter().filter(|x| x.0 == "debts-stuck").count(), 1);
}

#[test]
fn a_branch_with_no_commit_of_its_own_is_not_taken_for_the_tasks_landing() {
    // The branch of a task that has not committed yet is at a commit of the base. Recorded as
    // the task's landing, its debt could be paid before the task landed, and the "did the task
    // touch the skipped test" check would read another commit's diff.
    let (s, d) = world();
    let p = d
        .project(d.project_id_by_name("scratch").unwrap())
        .unwrap()
        .clone();
    git::run(&s.repo, &["branch", &p.branch(101), &tip(&d)]).unwrap();
    let id = d
        .store
        .add_debt(101, "scratch", "suite:checks", "skipped", "brian", false, 0)
        .unwrap();
    d.store
        .put_suite_green("scratch", "checks", &tip(&d), 5, now())
        .unwrap();
    assert_eq!(suites::settle_debts(&d), 0);
    let r = row(&d, id);
    assert_eq!((r.status.as_str(), r.landed.as_str()), ("open", ""));
}

/// Commit a file on `branch`, merge it into the base and push; the branch's commit.
fn merge_branch(s: &Scratch, branch: &str, file: &str) -> String {
    let dir = s.repo.parent().unwrap().join("pusher");
    sh(&dir, &["checkout", "-q", "-b", branch]);
    std::fs::write(dir.join(file), "work\n").unwrap();
    sh(&dir, &["add", file]);
    sh(&dir, &["commit", "-q", "-m", "work"]);
    let head = sh(&dir, &["rev-parse", "HEAD"]).trim().to_string();
    sh(&dir, &["checkout", "-q", "main"]);
    let subject = format!("Merge branch '{branch}'");
    sh(&dir, &["merge", "-q", "--no-ff", "-m", &subject, branch]);
    sh(&dir, &["push", "-q", "origin", "main"]);
    sh(&s.repo, &["fetch", "-q", "origin"]);
    head
}

#[test]
fn a_wrong_landed_commit_is_corrected_from_the_merge_and_a_proof_without_it_is_reopened() {
    let (s, d) = world();
    let p = d
        .project(d.project_id_by_name("scratch").unwrap())
        .unwrap()
        .clone();
    // A task that landed with no merge: its commit is on the base's first-parent line.
    let filed = d
        .emit(EventKind::TaskFiled {
            project: d.project_id_by_name("scratch").unwrap(),
            title: "t".into(),
            body: "b".into(),
            priority: Priority::Normal,
            trust: TrustSource::Owner,
            explored: false,
            proposed: false,
            blockers: vec![],
            not_before: None,
        })
        .unwrap();
    let fast = filed
        .effects
        .iter()
        .find_map(|e| match e {
            Effect::TaskCreated { task } => Some(*task),
            _ => None,
        })
        .unwrap();
    d.emit(EventKind::ClosedNoChange {
        task: fast,
        reason: "landed".into(),
    })
    .unwrap();
    let base = tip(&d);
    let first = merge_branch(&s, &p.branch(201), "one");
    let second = merge_branch(&s, &p.branch(202), "two");
    let now_tip = tip(&d);
    let paid = |task: u64, landed: &str, green: &str| {
        let id = d
            .store
            .add_debt(
                task,
                "scratch",
                "suite:checks",
                "skipped",
                "brian",
                false,
                0,
            )
            .unwrap();
        d.store.set_debt_landed(id, landed).unwrap();
        let how = format!("checks green on main at {} since", &green[..10]);
        assert!(d.store.pay_debt(id, now(), &how).unwrap());
        id
    };
    let unproven = paid(201, &base, &base);
    let proven = paid(202, &base, &now_tip);
    let forwarded = paid(fast.0, &base, &base);
    let kept = row(&d, forwarded);

    suites::repair_debt_landed(&d);
    let r = row(&d, unproven);
    assert_eq!((r.status.as_str(), r.landed.as_str()), ("open", &*first));
    assert!(r.last_result.starts_with("reopened:"), "{}", r.last_result);
    assert_eq!((r.how.as_str(), r.paid_at), ("", 0));
    let r = row(&d, proven);
    assert_eq!((r.status.as_str(), r.landed.as_str()), ("paid", &*second));
    assert_eq!(row(&d, forwarded), kept);

    let after = [row(&d, unproven), row(&d, proven), row(&d, forwarded)];
    assert_eq!(suites::repair_debt_landed(&d), Default::default());
    assert_eq!(
        [row(&d, unproven), row(&d, proven), row(&d, forwarded)],
        after
    );
    // The reopened debt settles from a later green in the normal way.
    d.store
        .put_suite_green("scratch", "checks", &now_tip, 5, now())
        .unwrap();
    assert_eq!(suites::settle_debts(&d), 1);
    assert_eq!(row(&d, unproven).status, "paid");
}
