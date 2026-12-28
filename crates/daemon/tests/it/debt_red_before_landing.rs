// SPDX-License-Identifier: GPL-3.0-or-later

//! #3559: a test that was already red on the base before a task landed does not hold that
//! task's debt open. Fixture store and git, no suite runs; nothing waits for time to pass.

use crate::support;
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
ci_jobs = ["exit-scripts (ubuntu-latest, *)"]
"#;

/// A base of three commits: setup, an earlier one (`before`) and the task's (`landed`, the
/// tip), whose file says `task_text`.
fn world(task_text: &str) -> (Scratch, Arc<Daemon>, String) {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project("scratch", "true", "");
    s.push_files(
        &[
            (".mason/mason.toml", DEF),
            ("checks.sh", "echo 1..1\necho 'ok 1 - a'\n"),
        ],
        "setup",
    );
    s.push_files(&[("earlier.txt", "earlier\n")], "earlier");
    s.push_files(&[("task.txt", task_text)], "the task");
    let d = s.start_with(|c| {
        c.debt_interval = std::time::Duration::ZERO;
        c.debt_red_backoff = std::time::Duration::from_secs(3600);
    });
    mason_daemon::attention::pause(&d, "", "claims", "test", 3600).unwrap();
    let p = d.project(d.project_id_by_name("scratch").unwrap()).unwrap();
    let before = git::run(
        &p.path,
        &["rev-parse", &format!("{}~1^{{tree}}", p.base_ref())],
    )
    .unwrap()
    .trim()
    .to_string();
    (s, d, before)
}

fn tip(d: &Arc<Daemon>) -> String {
    let p = d.project(d.project_id_by_name("scratch").unwrap()).unwrap();
    crate::support::tip_of(&p.path, &p.base_ref())
}

fn tree_of(d: &Arc<Daemon>, rev: &str) -> String {
    let p = d.project(d.project_id_by_name("scratch").unwrap()).unwrap();
    git::run(&p.path, &["rev-parse", &format!("{rev}^{{tree}}")])
        .unwrap()
        .trim()
        .to_string()
}

fn landed_debt(d: &Arc<Daemon>, task: u64, scope: &str) -> u64 {
    let id = d
        .store
        .add_debt(task, "scratch", scope, "skipped", "brian", false, 0)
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

fn names(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

fn red_at_tip(d: &Arc<Daemon>, v: &[&str]) {
    d.store
        .put_suite_red("scratch", "checks", &tip(d), &names(v), now())
        .unwrap();
}

#[test]
fn a_test_red_on_a_tree_without_the_task_does_not_hold_its_debt() {
    let (_s, d, before) = world("hello\n");
    let id = landed_debt(&d, 301, "suite:checks");
    d.store
        .put_test_reds(
            "scratch",
            "fam",
            &before,
            &names(&["s1022", "s1039"]),
            now(),
        )
        .unwrap();
    red_at_tip(&d, &["s1022", "s1039"]);
    assert_eq!(suites::settle_debts(&d), 1);
    let r = row(&d, id);
    assert_eq!(r.status, "paid");
    assert!(
        r.how
            .starts_with("red before #301 landed: s1022 red at tree"),
        "{}",
        r.how
    );
    assert!(r.how.contains("s1039"), "{}", r.how);
}

#[test]
fn a_test_first_red_after_the_task_landed_keeps_the_debt_open() {
    let (_s, d, before) = world("hello\n");
    let id = landed_debt(&d, 302, "suite:checks");
    // s1022 was red before; s2000 is red only on the tree that holds the task.
    d.store
        .put_test_reds("scratch", "fam", &before, &names(&["s1022"]), now())
        .unwrap();
    d.store
        .put_test_reds(
            "scratch",
            "fam",
            &tree_of(&d, &tip(&d)),
            &names(&["s2000"]),
            now(),
        )
        .unwrap();
    red_at_tip(&d, &["s1022", "s2000"]);
    assert_eq!(suites::settle_debts(&d), 0);
    assert_eq!(row(&d, id).status, "open");
}

#[test]
fn a_red_the_task_touched_keeps_the_debt_open_even_if_it_was_red_before() {
    let (_s, d, before) = world("s1022 is mentioned by the task\n");
    let id = landed_debt(&d, 303, "suite:checks");
    d.store
        .put_test_reds("scratch", "fam", &before, &names(&["s1022"]), now())
        .unwrap();
    red_at_tip(&d, &["s1022"]);
    assert_eq!(suites::settle_debts(&d), 0);
    assert_eq!(row(&d, id).status, "open");
}

#[test]
fn a_timeout_suffix_names_the_same_test() {
    let (_s, d, before) = world("hello\n");
    let id = landed_debt(&d, 304, "suite:checks");
    // Recorded with the note, failing without it, and the other way round.
    d.store
        .put_test_reds(
            "scratch",
            "fam",
            &before,
            &names(&["s14 (over 900 s)", "s15"]),
            now(),
        )
        .unwrap();
    red_at_tip(&d, &["s14", "s15 (over 900 s)"]);
    assert_eq!(suites::settle_debts(&d), 1);
    let r = row(&d, id);
    assert_eq!(r.status, "paid");
    assert!(
        r.how.contains("s14 red at tree") && r.how.contains("s15 red at tree"),
        "{}",
        r.how
    );
}

struct Ci {
    sha: String,
    log: String,
}

impl mason_daemon::ci_watch::Source for Ci {
    fn runs(&self, _: &str) -> Result<Vec<mason_adapters::github::ActionsRun>, String> {
        Ok(vec![mason_adapters::github::ActionsRun {
            id: 7,
            workflow: "ci".into(),
            sha: self.sha.clone(),
            url: String::new(),
            created_ms: 1,
            conclusion: Some("failure".into()),
            event: "push".into(),
        }])
    }
    fn jobs(&self, _: u64) -> Result<Vec<mason_adapters::github::ActionsJob>, String> {
        Ok(vec![
            ("exit-scripts (ubuntu-latest, 1/2)", "success"),
            ("exit-scripts (ubuntu-latest, 2/2)", "failure"),
        ]
        .into_iter()
        .enumerate()
        .map(|(i, (n, c))| mason_adapters::github::ActionsJob {
            id: i as u64,
            name: n.into(),
            conclusion: Some(c.into()),
            status: "completed".into(),
        })
        .collect())
    }
    fn log_tail(&self, job: u64) -> Option<String> {
        (job == 1).then(|| self.log.clone())
    }
}

#[test]
fn a_ci_run_red_only_on_scripts_red_before_the_task_settles_its_step_debt() {
    let (_s, d, before) = world("hello\n");
    let pid = d.project_id_by_name("scratch").unwrap();
    let id = landed_debt(&d, 305, "step:test");
    d.store
        .put_test_reds("scratch", "fam", &before, &names(&["s1022", "s14"]), now())
        .unwrap();
    let ci = Ci {
        sha: tip(&d),
        log: "PASS s1\nFAIL s1022 (exit 1)\nFAIL s14 (over 900 s)\nFAIL s9 (not run: out of time; 5 s left)\n"
            .into(),
    };
    // A red run is never recorded as a green.
    assert_eq!(suites::record_ci_greens(&d, pid, &ci), 0);
    assert!(d
        .store
        .suite_green_bases("scratch", "checks")
        .unwrap()
        .is_empty());
    assert_eq!(suites::settle_debts(&d), 1);
    let r = row(&d, id);
    assert_eq!(r.status, "paid");
    assert!(r.how.starts_with("red before #305 landed"), "{}", r.how);
}

#[test]
fn a_ci_red_with_a_script_never_red_before_keeps_the_step_debt_open() {
    let (_s, d, before) = world("hello\n");
    let pid = d.project_id_by_name("scratch").unwrap();
    let id = landed_debt(&d, 307, "step:test");
    d.store
        .put_test_reds("scratch", "fam", &before, &names(&["s1022"]), now())
        .unwrap();
    let ci = Ci {
        sha: tip(&d),
        log: "FAIL s1022 (exit 1)\nFAIL s77 (exit 1)\n".into(),
    };
    assert_eq!(suites::record_ci_greens(&d, pid, &ci), 0);
    assert_eq!(suites::settle_debts(&d), 0);
    assert_eq!(row(&d, id).status, "open");
}

#[test]
fn a_red_that_names_no_test_never_settles() {
    let (_s, d, _before) = world("hello\n");
    let id = landed_debt(&d, 308, "suite:checks");
    red_at_tip(&d, &[]);
    d.store.debt_red_run(id, now(), &[]).unwrap();
    d.store.debt_red_run(id, now(), &[]).unwrap();
    assert_eq!(suites::settle_debts(&d), 0);
    assert_eq!(row(&d, id).status, "open");
}

#[test]
fn the_red_streak_counts_repay_runs_that_fail_on_the_same_names() {
    let (_s, d, _before) = world("hello\n");
    let id = landed_debt(&d, 309, "suite:checks");
    // The run notes differ between runs, and a script that never ran comes and goes.
    suites::mark_tried_covering(
        &d,
        "scratch",
        "checks",
        &names(&["s1039", "s14 (over 900 s)", "s1022"]),
    );
    suites::mark_tried_covering(
        &d,
        "scratch",
        "checks",
        &names(&[
            "s1022",
            "s14 (over 901 s)",
            "s1039",
            "s12 (not run: out of time; 5 s left)",
        ]),
    );
    assert_eq!(row(&d, id).red_streak, 2);
    assert_eq!(row(&d, id).red_tests, "s1022\ns1039\ns14");
    // Other names start the count again.
    suites::mark_tried_covering(&d, "scratch", "checks", &names(&["s1022"]));
    assert_eq!(row(&d, id).red_streak, 1);
}
