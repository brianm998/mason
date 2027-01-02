// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 4448: a test that fails only under load is run alone at the same commit before anything
//! is filed, entered or held for it. No timing assertions: the fake test fails unless the run
//! says it is alone (`MASON_RUN_ALONE`).

use crate::support;
use mason_adapters::github::{ActionsJob, WorkflowRun};
use mason_core::ci_schedule::{Failed, Follow, Phase};
use mason_core::*;
use mason_daemon::ci_schedule::{encode, follow, Host, Repo};
use mason_daemon::schedule::CiSpec;
use mason_daemon::Daemon;
use mason_store::{FullTestRow, ScheduleRow};
use serde_json::json;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use support::*;

const DEF: &str = r#"schema = 1
start = "develop"

[resource.test-suite]
count = 1

[step.develop]
type = "agent"
category = "developing"
next = "test"

[step.test]
type = "test"
category = "testing"
uses = { test-suite = 1 }
suites = ["cargo-workspace"]
on_red = "develop"
max_rounds = 3
next = "land"

[suite.cargo-workspace]
ci_jobs = ["test (*)"]
command = "sh checks.sh"
rerun = "sh checks.sh {tests}"
parser = "regex"
pass_regex = '^PASS (.+)$'
fail_regex = '^FAIL (.+)$'
min_tests = 1
level = "unit"

[step.land]
type = "landing"
category = "landing"
"#;

struct W {
    s: Scratch,
    d: Arc<Daemon>,
    pid: ProjectId,
    /// One line for each alone run of the fake suite.
    runs: PathBuf,
}

/// The fake suite: `t_busy` fails on a busy machine, and alone too unless `passes_alone`.
fn checks(runs: &std::path::Path, passes_alone: bool) -> String {
    format!(
        "#!/bin/sh\n\
         if [ -n \"$MASON_RUN_ALONE\" ]; then\n\
           echo x >> '{}'\n\
           if {passes_alone}; then echo 'PASS t_busy'; exit 0; fi\n\
         fi\n\
         echo 'PASS t_ok'\n\
         echo 'FAIL t_busy'\n\
         exit 1\n",
        runs.display()
    )
}

/// Commit `files` in the project's repository and push them; the new commit.
fn commit(s: &Scratch, files: &[(&str, &str)]) -> String {
    for (path, body) in files {
        let file = s.repo.join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, body).unwrap();
    }
    sh(&s.repo, &["add", "-A"]);
    sh(&s.repo, &["commit", "-q", "-m", "files"]);
    sh(&s.repo, &["push", "-q", "origin", "HEAD:main"]);
    sh(&s.repo, &["rev-parse", "HEAD"]).trim().to_string()
}

fn start(passes_alone: bool, admit: bool) -> W {
    let change = json!([
        {"sh": "echo hi > hello.txt && git add -A && git -c user.name=t -c user.email=t@t commit -qm change"},
        {"call": {"tool": "submit_change", "args": {"summary": "change", "head": "$HEAD"}}}
    ]);
    let s = Scratch::new("false", json!({"steps": {"develop": [change]}}));
    let runs = s.data_dir.parent().unwrap().join("alone-runs");
    let script = checks(&runs, passes_alone);
    commit(&s, &[(".mason/mason.toml", DEF), ("checks.sh", &script)]);
    let d = s.start_with(|c| {
        if !admit {
            c.max_concurrent = 0;
        }
        c.red_alone_wait = Duration::from_secs(1);
    });
    let pid = d.project_id_by_name("scratch").unwrap();
    W { s, d, pid, runs }
}

fn alone_runs(w: &W) -> usize {
    std::fs::read_to_string(&w.runs).map_or(0, |t| t.lines().count())
}

fn head(w: &W) -> String {
    sh(&w.s.repo, &["rev-parse", "HEAD"]).trim().to_string()
}

fn titles(d: &Arc<Daemon>) -> Vec<String> {
    d.world()
        .unwrap()
        .tasks
        .values()
        .map(|t| t.title.clone())
        .collect()
}

fn flakes(d: &Arc<Daemon>) -> Vec<(String, String, String, u64)> {
    d.store.base_flaky_since(0).unwrap()
}

struct Fake {
    sha: String,
    log: String,
}

impl Host for Fake {
    fn runs(&self, _w: &str, _b: &str) -> Result<Vec<WorkflowRun>, String> {
        Ok(vec![WorkflowRun {
            id: 7,
            workflow: "CI".into(),
            sha: self.sha.clone(),
            url: "https://github.com/o/r/actions/runs/7".into(),
            created_ms: 7,
            status: "completed".into(),
            conclusion: Some("failure".into()),
            event: "workflow_dispatch".into(),
            title: "Full".into(),
            attempt: 2,
        }])
    }
    fn dispatch(&self, _w: &str, _r: &str, _i: &[(String, String)]) -> Result<(), String> {
        Ok(())
    }
    fn jobs(&self, _run: u64) -> Result<Vec<ActionsJob>, String> {
        Ok(vec![ActionsJob {
            id: 0,
            name: "test (linux)".into(),
            conclusion: Some("failure".into()),
            status: "completed".into(),
        }])
    }
    fn log_tail(&self, _job: u64) -> Option<String> {
        Some(self.log.clone())
    }
    fn rerun_failed(&self, _run: u64) -> Result<(), String> {
        Ok(())
    }
    fn cancel_run(&self, _run: u64) -> Result<(), String> {
        Ok(())
    }
}

struct Tip(String);

impl Repo for Tip {
    fn fetch(&self) -> Result<(), String> {
        Ok(())
    }
    fn tip(&self) -> Result<String, String> {
        Ok(self.0.clone())
    }
    fn file_at_tip(&self, _p: &str) -> Result<String, String> {
        Err("no such file".into())
    }
    fn changed_since(&self, _sha: &str) -> Option<Vec<String>> {
        None
    }
}

const BUSY_LOG: &str = "test t_busy ... FAILED\n\nfailures:\n\n---- t_busy stdout ----\n\
     thread 't_busy' panicked at crates/a/src/x.rs:3:4:\nwaited too long\n";

/// The nightly run at `sha`, red twice with `log`: judge and file it. Returns what it said.
fn nightly(w: &W, sha: &str, log: &str) -> String {
    let host = Fake {
        sha: sha.into(),
        log: log.into(),
    };
    let ci = CiSpec {
        workflow: "full.yml".into(),
        run_name: "Full".into(),
        group_by: mason_core::ci_schedule::GroupBy::parse("<group>/<leg>").unwrap(),
        max_tickets: 6,
        ..Default::default()
    };
    let mut row = ScheduleRow {
        name: "scratch/nightly".into(),
        project: "scratch".into(),
        kind: "ci".into(),
        every_ms: 86_400_000,
        ..Default::default()
    };
    row.follow = encode(&Follow {
        run_id: 7,
        phase: Phase::Await2,
        at: 500,
        before: vec![],
        failures: vec![Failed {
            job: "test (linux)".into(),
            conclusion: "failure".into(),
            log: log.into(),
            infra: None,
        }],
    });
    w.d.store
        .add_full_test(&FullTestRow {
            project: "scratch".into(),
            schedule: "nightly".into(),
            commit: sha.into(),
            trigger: "nightly".into(),
            started_ms: 1,
            ..Default::default()
        })
        .unwrap();
    follow(
        &w.d,
        w.pid,
        &ci,
        "nightly",
        &host,
        &Tip(sha.into()),
        &mut row,
        1_000,
    )
}

fn verdict_of(w: &W, sha: &str) -> String {
    w.d.store
        .full_tests("scratch", "nightly")
        .unwrap()
        .into_iter()
        .find(|r| r.commit == sha)
        .unwrap()
        .verdict
}

fn file(w: &W) -> TaskId {
    file_task_as(
        &w.d,
        "Busy",
        "Please do it.",
        true,
        TrustSource::Owner,
        false,
    )
}

#[test]
fn a_base_red_that_passes_alone_files_no_task_and_sets_no_hold() {
    let w = start(true, true);
    let t = file(&w);
    wait_for("the task to pass its test step", 180, || {
        matches!(state_of(&w.d, t), State::Landing | State::Landed)
    });
    assert_eq!(titles(&w.d), vec!["Busy".to_string()]);
    assert!(w.d.store.ledger().unwrap().is_empty());
    assert!(w.d.store.postland_holds().unwrap().is_empty());
    let rows = flakes(&w.d);
    assert!(
        rows.iter()
            .any(|r| r.0 == "cargo-workspace" && r.1 == "t_busy"),
        "{rows:?}"
    );
    assert_eq!(
        steps_run(&w.d, t)
            .iter()
            .filter(|s| *s == "develop")
            .count(),
        1
    );
}

#[test]
fn a_base_red_that_fails_alone_three_times_is_filed_as_today() {
    let w = start(false, true);
    file(&w);
    wait_for("the fix task", 180, || {
        titles(&w.d)
            .iter()
            .any(|t| t.starts_with("t_busy fails on "))
    });
    let fix =
        w.d.world()
            .unwrap()
            .tasks
            .values()
            .find(|t| t.title.starts_with("t_busy fails on "))
            .cloned()
            .unwrap();
    assert_eq!(fix.priority, Priority::Urgent);
    assert!(w
        .d
        .store
        .ledger()
        .unwrap()
        .iter()
        .any(|r| r.test == "t_busy"));
    assert_eq!(alone_runs(&w), 3);
    assert!(flakes(&w.d).is_empty());
    // On record as failing alone: landing may file a task for it (decision 4786).
    assert!(mason_daemon::runs_alone::failed_alone(
        &w.d.store,
        "scratch",
        "cargo-workspace",
        "t_busy",
        mason_daemon::daemon::now_ms(),
    ));
}

#[test]
fn a_nightly_red_that_passes_alone_leaves_the_verdict_green_and_is_recorded_flaky() {
    let w = start(true, false);
    let sha = head(&w);
    let said = nightly(&w, &sha, BUSY_LOG);
    assert!(
        said.contains("1 test(s) failed under load and passed alone"),
        "{said}"
    );
    assert_eq!(verdict_of(&w, &sha), "green", "{said}");
    assert!(titles(&w.d).is_empty(), "{:?}", titles(&w.d));
    assert!(w.d.store.ledger().unwrap().is_empty());
    let rows = flakes(&w.d);
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!((rows[0].1.as_str(), rows[0].2.as_str()), ("t_busy", &*sha));
    assert_eq!(alone_runs(&w), 1, "stops at the first pass");
}

#[test]
fn base_flakes_at_three_commits_quarantine_the_test_and_file_one_normal_task() {
    let w = start(true, false);
    for n in 0..3 {
        assert!(
            w.d.store
                .quarantined(mason_daemon::daemon::now_ms())
                .unwrap()
                .is_empty(),
            "not before the third commit ({n})"
        );
        let sha = commit(&w.s, &[("n.txt", &n.to_string())]);
        nightly(&w, &sha, BUSY_LOG);
    }
    let q =
        w.d.store
            .quarantined(mason_daemon::daemon::now_ms())
            .unwrap();
    assert!(q.iter().any(|q| q.1 == "t_busy"), "{q:?}");
    let filed = titles(&w.d);
    assert_eq!(filed, vec!["flaky: cargo-workspace t_busy".to_string()]);
    let task = w.d.world().unwrap().tasks.values().next().cloned().unwrap();
    assert_eq!(task.priority, Priority::Normal);
}

#[test]
fn a_hold_waiting_only_on_tests_that_pass_alone_is_lifted() {
    let w = start(true, false);
    let red = vec![("cargo-workspace".to_string(), "t_busy".to_string())];
    w.d.store
        .put_postland_hold_red("scratch", "t_busy went red on the base", None, &red, 0)
        .unwrap();
    nightly(&w, &head(&w), BUSY_LOG);
    assert!(w.d.store.postland_holds().unwrap().is_empty());
}

#[test]
fn an_alone_run_that_cannot_start_leaves_the_red_standing() {
    let w = start(true, false);
    // Someone else has the only test slot.
    w.d.broker.declare("test-suite", 1);
    let needs = mason_daemon::sched::needs_of(
        &std::collections::BTreeMap::from([("test-suite".to_string(), 1)]),
        None,
    );
    let rank = mason_scheduler::Rank::new(false, 0, 0, 0, 0, false);
    let _held =
        w.d.broker
            .acquire_beside(TaskId(999), "held", rank, needs, &|| true, &mut |_| {})
            .unwrap();
    let sha = head(&w);
    let said = nightly(&w, &sha, BUSY_LOG);
    assert!(said.contains("could not run alone"), "{said}");
    assert_eq!(verdict_of(&w, &sha), "red", "{said}");
    assert_eq!(titles(&w.d).len(), 1, "filed as today: {said}");
    assert_eq!(alone_runs(&w), 0);
    assert!(flakes(&w.d).is_empty());
}

#[test]
fn a_red_that_names_no_test_is_not_run_alone() {
    let w = start(true, false);
    let sha = head(&w);
    let said = nightly(&w, &sha, "the job broke\n");
    assert_eq!(verdict_of(&w, &sha), "red", "{said}");
    assert_eq!(titles(&w.d).len(), 1, "{said}");
    assert_eq!(alone_runs(&w), 0);
    assert!(flakes(&w.d).is_empty());
}
