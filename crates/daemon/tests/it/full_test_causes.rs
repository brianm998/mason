// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 3746: a red full test files one task per cause, not per shard, drops none, and enters
//! every script and test that failed twice into the known-red ledger. No timing assertions.

use crate::support;
use mason_adapters::github::{ActionsJob, WorkflowRun};
use mason_core::ci_schedule::{Follow, Phase};
use mason_core::*;
use mason_daemon::ci_schedule::{encode, follow, Host, Repo};
use mason_daemon::exitcov_job::{plan, Why};
use mason_daemon::exitcov_reds::{never_run_first, LEDGER_OWNER};
use mason_daemon::schedule::CiSpec;
use mason_daemon::Daemon;
use mason_store::{LedgerRow, ScheduleRow};
use std::collections::BTreeMap;
use std::sync::Arc;
use support::*;

const DEF: &str = r#"schema = 1
start = "develop"

[step.develop]
type = "agent"
category = "developing"
next = "land"

[step.land]
type = "landing"
category = "landing"
on_red = "develop"
max_rounds = 3

[suite.cargo-workspace]
ci_jobs = ["test (*)"]
command = "true"
parser = "regex"
pass_regex = '^PASS (.+)$'
fail_regex = '^FAIL (.+)$'
min_tests = 1
level = "unit"

[suite.exit-scripts]
command = "sh run-changed-exit-scripts.sh"
parser = "regex"
pass_regex = '^PASS (.+)$'
fail_regex = '^FAIL (.+)$'
min_tests = 1
level = "unit"
"#;

/// One job of the run: name, conclusion, log. It does the same on the rerun.
type Job<'a> = (&'a str, &'a str, String);

struct Fake {
    sha: String,
    jobs: Vec<(String, String, String)>,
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
        Ok(self
            .jobs
            .iter()
            .enumerate()
            .map(|(i, (name, c, _))| ActionsJob {
                id: i as u64,
                name: name.clone(),
                conclusion: Some(c.clone()),
                status: "completed".into(),
            })
            .collect())
    }
    fn log_tail(&self, job: u64) -> Option<String> {
        self.jobs.get(job as usize).map(|j| j.2.clone())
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

struct W {
    s: Scratch,
    d: Arc<Daemon>,
    pid: ProjectId,
}

fn commit(s: &Scratch, path: &str, body: &str) -> String {
    let file = s.repo.join(path);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, body).unwrap();
    sh(&s.repo, &["add", "-A"]);
    sh(&s.repo, &["commit", "-q", "-m", path]);
    sh(&s.repo, &["push", "-q", "origin", "HEAD:main"]);
    sh(&s.repo, &["rev-parse", "HEAD"]).trim().to_string()
}

fn start() -> W {
    let s = Scratch::new("true", happy_script());
    commit(&s, ".mason/mason.toml", DEF);
    // Nothing is admitted, so a filed task stays open.
    let d = s.start_with(|c| c.max_concurrent = 0);
    let pid = d.project_id_by_name("scratch").unwrap();
    W { s, d, pid }
}

/// The run of `sha` with these jobs was rerun and has finished: judge and file it.
fn judge(w: &W, max: usize, sha: &str, jobs: &[Job]) -> String {
    judge_at(w, max, sha, sha, jobs)
}

/// [`judge`] with develop's head at `tip`.
fn judge_at(w: &W, max: usize, sha: &str, tip: &str, jobs: &[Job]) -> String {
    let host = Fake {
        sha: sha.into(),
        jobs: jobs
            .iter()
            .map(|(n, c, l)| (n.to_string(), c.to_string(), l.clone()))
            .collect(),
    };
    let ci = CiSpec {
        workflow: "full.yml".into(),
        run_name: "Full".into(),
        group_by: mason_core::ci_schedule::GroupBy::parse("<group>/<leg>").unwrap(),
        max_tickets: max,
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
        failures: jobs
            .iter()
            .filter(|j| j.1 != "success")
            .map(|(n, c, l)| mason_core::ci_schedule::Failed {
                job: n.to_string(),
                conclusion: c.to_string(),
                log: l.clone(),
                infra: None,
            })
            .collect(),
    });
    follow(
        &w.d,
        w.pid,
        &ci,
        "nightly",
        &host,
        &Tip(tip.into()),
        &mut row,
        1_000,
    )
}

/// The log of an exit-script shard in which each `(script, cause)` failed.
fn shard(failed: &[(String, &str)]) -> String {
    let mut log = String::new();
    for (id, _) in failed {
        log.push_str(&format!(
            "2026-12-22T01:00:00.0000000Z == scripts/exit/{id}.sh\nFAILED: scripts/exit/{id}.sh\n"
        ));
    }
    for (id, cause) in failed {
        log.push_str(&format!("  cause {id}: {cause}\n"));
    }
    log.push_str("FAILED scripts:");
    for (id, _) in failed {
        log.push_str(&format!(" scripts/exit/{id}.sh"));
    }
    log.push('\n');
    log
}

fn ids(from: usize, n: usize) -> Vec<String> {
    (from..from + n).map(|i| format!("s{i}")).collect()
}

fn with<'a>(ids: &[String], cause: &'a str) -> Vec<(String, &'a str)> {
    ids.iter().map(|i| (i.clone(), cause)).collect()
}

fn tasks(d: &Arc<Daemon>) -> Vec<Task> {
    let mut t: Vec<Task> = d.world().unwrap().tasks.values().cloned().collect();
    t.sort_by_key(|t| t.id.0);
    t
}

fn ledger(d: &Arc<Daemon>) -> BTreeMap<String, LedgerRow> {
    d.store
        .ledger()
        .unwrap()
        .into_iter()
        .map(|r| (r.test.clone(), r))
        .collect()
}

fn names(t: &Task, ids: &[String]) -> bool {
    ids.iter().all(|i| t.body.contains(&format!("\n- `{i}`\n")))
}

#[test]
fn one_cause_over_many_shards_files_one_task() {
    let w = start();
    let jobs: Vec<(String, String)> = (0..4)
        .map(|i| {
            let failed = ids(100 + i * 2, 2);
            (
                format!("exit-scripts (ubuntu-latest, {i})"),
                shard(&with(&failed, "error: the manifest row is not covered")),
            )
        })
        .collect();
    let jobs: Vec<Job> = jobs
        .iter()
        .map(|(n, l)| (n.as_str(), "failure", l.clone()))
        .collect();
    let said = judge(&w, 6, "tipsha", &jobs);
    let t = tasks(&w.d);
    assert_eq!(t.len(), 1, "{said}");
    assert!(names(&t[0], &ids(100, 8)), "{}", t[0].body);
    assert!(t[0].body.contains("CI/exit-scripts (ubuntu-latest, 3)"));
    assert!(said.contains("1 cause, 8 tests"), "{said}");

    // The same reds again: the open task has them.
    let said = judge(&w, 6, "tipsha", &jobs);
    assert_eq!(tasks(&w.d).len(), 1, "{said}");
    assert!(said.contains("already named"), "{said}");
}

#[test]
fn causes_over_the_cap_are_listed_in_one_last_task() {
    let w = start();
    let groups = [
        (ids(100, 5), "error: no socket"),
        (ids(200, 4), "error: no database"),
        (ids(300, 3), "error: no token"),
        (ids(400, 2), "error: no branch"),
        (ids(500, 1), "error: no lock"),
    ];
    let failed: Vec<(String, &str)> = groups.iter().flat_map(|(i, c)| with(i, c)).collect();
    let jobs = [
        ("exit-scripts (ubuntu-latest, 1)", "failure", shard(&failed)),
        ("lint", "failure", "the job broke".to_string()),
    ];
    let said = judge(&w, 3, "tipsha", &jobs);
    let t = tasks(&w.d);
    assert_eq!(t.len(), 3, "{said}");
    assert!(names(&t[0], &groups[0].0), "{}", t[0].body);
    assert!(names(&t[1], &groups[1].0), "{}", t[1].body);
    for (i, cause) in &groups[2..] {
        assert!(names(&t[2], i), "{}", t[2].body);
        assert!(t[2].body.contains(cause), "{}", t[2].body);
    }
    assert!(t[2].body.contains("CI/lint"), "{}", t[2].body);
    assert!(said.contains("1 cause, 5 tests"), "{said}");
    assert!(said.contains("4 causes, 6 tests"), "{said}");
    assert!(!said.contains("left unfiled"), "{said}");

    let said = judge(&w, 3, "tipsha", &jobs);
    assert_eq!(tasks(&w.d).len(), 3, "{said}");
}

#[test]
fn every_red_script_of_a_full_test_is_in_the_ledger() {
    let w = start();
    let test = "test a::one ... FAILED\n\nfailures:\n\n---- a::one stdout ----\n\
                thread 'a::one' panicked at crates/a/src/x.rs:3:4:\nno socket\n\n\
                test result: FAILED. 0 passed; 1 failed\n";
    let jobs = [
        (
            "exit-scripts (ubuntu-latest, 1)",
            "failure",
            shard(&with(&ids(100, 3), "error: no socket")),
        ),
        (
            "exit-scripts (ubuntu-latest, 2)",
            "failure",
            shard(&with(&ids(200, 2), "error: no token")),
        ),
        ("test (ubuntu-latest, rest, 1)", "failure", test.to_string()),
    ];
    let said = judge(&w, 2, "tipsha", &jobs);
    let entries = ledger(&w.d);
    let t = tasks(&w.d);
    assert_eq!(t.len(), 2, "{said}");
    let mut all = ids(100, 3);
    all.extend(ids(200, 2));
    all.push("a::one".into());
    assert_eq!(entries.len(), all.len(), "{entries:?}");
    for name in &all {
        let r = &entries[name];
        assert_eq!(r.owner, LEDGER_OWNER, "{name}");
        let suite = if name == "a::one" {
            "cargo-workspace"
        } else {
            "exit-scripts"
        };
        assert_eq!(r.suite, suite, "{name}");
        let task = t.iter().find(|t| Some(t.id.0) == r.fix_task).unwrap();
        assert!(names(task, std::slice::from_ref(name)), "{}", task.body);
    }
    let now = mason_daemon::daemon::now_ms();
    let tally = mason_daemon::attention::known_red_tally(&w.d, &w.d.world().unwrap(), now);
    assert!(tally.is_empty(), "{tally:?}");
}

#[test]
fn reds_of_a_commit_develop_has_left_are_filed_but_not_entered_in_the_ledger() {
    let w = start();
    let jobs = [(
        "exit-scripts (ubuntu-latest, 1)",
        "failure",
        shard(&with(&ids(100, 3), "error: no socket")),
    )];
    let said = judge_at(&w, 6, "tipsha", "newsha", &jobs);
    let t = tasks(&w.d);
    assert_eq!(t.len(), 1, "{said}");
    assert!(names(&t[0], &ids(100, 3)), "{}", t[0].body);
    assert!(
        t[0].body.contains("still there on the current head"),
        "{}",
        t[0].body
    );
    // Landing must not excuse a test that may be fixed by now.
    assert!(ledger(&w.d).is_empty(), "{:?}", ledger(&w.d));

    // The same reds on the head: the open task's tests go in.
    let said = judge(&w, 6, "tipsha", &jobs);
    assert_eq!(tasks(&w.d).len(), 1, "{said}");
    assert_eq!(ledger(&w.d).len(), 3, "{said}");
}

#[test]
fn a_cause_with_twenty_scripts_names_the_harness() {
    let w = start();
    let green = commit(&w.s, "scripts/cargo-only.sh", "# one\n");
    let id =
        w.d.store
            .add_full_test(&mason_store::FullTestRow {
                project: "scratch".into(),
                schedule: "nightly".into(),
                commit: green,
                trigger: "nightly".into(),
                started_ms: 1,
                ..Default::default()
            })
            .unwrap();
    w.d.store.finish_full_test(id, 2, "green", "").unwrap();
    let sha = commit(&w.s, "scripts/cargo-only.sh", "# two\n");
    let mut failed = with(&ids(100, 20), "error: the row is not covered");
    failed.extend(with(&ids(200, 19), "error: no socket"));
    let jobs = [("exit-scripts (ubuntu-latest, 1)", "failure", shard(&failed))];
    judge(&w, 6, &sha, &jobs);
    let t = tasks(&w.d);
    assert_eq!(t.len(), 2);
    let first = t[0].body.lines().next().unwrap();
    assert!(first.contains("shared harness"), "{first}");
    assert!(
        first.contains("changed since the last green full test"),
        "{first}"
    );
    assert!(
        first.ends_with("`scripts/cargo-only.sh`."),
        "the changed file is named: {first}"
    );
    assert!(!t[1].body.contains("shared harness"), "{}", t[1].body);
}

#[test]
fn scripts_of_a_cut_off_job_are_listed_and_not_red() {
    let w = start();
    let cut = "MASON-EXIT-PLAN s7 s8 s9\n== scripts/exit/s7.sh\ns7: 3 s\n\
               FAIL s9 (not run: out of time; run again)\n";
    let jobs = [
        (
            "exit-scripts (ubuntu-latest, 1)",
            "failure",
            shard(&with(&ids(100, 1), "error: no socket")),
        ),
        (
            "exit-scripts (ubuntu-latest, 2)",
            "cancelled",
            cut.to_string(),
        ),
    ];
    let said = judge(&w, 6, "tipsha", &jobs);
    assert_eq!(said.matches("never ran").count(), 1, "{said}");
    assert!(
        said.contains("2 exit script(s) never ran: s8, s9"),
        "{said}"
    );
    let t = tasks(&w.d);
    assert_eq!(t.len(), 1, "{said}");
    assert!(!t[0].body.contains("`s8`"), "{}", t[0].body);
    assert_eq!(ledger(&w.d).keys().collect::<Vec<_>>(), ["s100"]);

    // The next coverage pass measures them before anything else.
    let hashes: BTreeMap<String, u64> = ["s2", "s8", "s9"]
        .iter()
        .map(|s| (format!("scripts/exit/{s}.sh"), 1))
        .collect();
    let mut todo = BTreeMap::from([("scripts/exit/s2.sh".to_string(), Why::Unmapped)]);
    never_run_first(&w.d, "scratch", &hashes, &mut todo);
    let (_, order) = plan(&todo, &BTreeMap::new(), &BTreeMap::new());
    let order: Vec<&str> = order.iter().map(|(_, s)| s.as_str()).collect();
    assert_eq!(
        order,
        [
            "scripts/exit/s8.sh",
            "scripts/exit/s9.sh",
            "scripts/exit/s2.sh"
        ]
    );
}
