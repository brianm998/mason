// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 3816 (decision 3631): a red base's problem is named by its cause, not by the newest
//! commit, and gets another diagnosis when the last one did not clear it. A fake CI host plays
//! the runs, the watch reads them, and the fake agent plays the sessions. Nothing here asserts
//! a duration.

#![cfg(unix)]

use crate::support::*;
use mason_adapter_api::service::{CommitRun, JobFailure};
use mason_adapters::github::{ActionsJob, ActionsRun};
use mason_core::ci_watch::Rules;
use mason_core::*;
use mason_daemon::ci_watch::Source;
use mason_daemon::{diagcause, diagproblem, Daemon};
use mason_protocol::ProjectProblem;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};

const CI: &str = "[ci]\nkind = \"command\"\ntrigger = \"true\"\nstatus = \"true\"\ncancel = \"true\"\npoll_s = 100000\ntimeout_s = 120\n";

/// A run with its jobs' names and conclusions.
type Run = (ActionsRun, Vec<(String, String)>);

/// The base branch's runs.
#[derive(Default)]
struct Host {
    runs: Mutex<Vec<Run>>,
}

impl Source for Host {
    fn runs(&self, _branch: &str) -> Result<Vec<ActionsRun>, String> {
        Ok(self
            .runs
            .lock()
            .unwrap()
            .iter()
            .map(|r| r.0.clone())
            .collect())
    }
    fn jobs(&self, run: u64) -> Result<Vec<ActionsJob>, String> {
        let runs = self.runs.lock().unwrap();
        let jobs = runs.iter().filter(|r| r.0.id == run).flat_map(|r| &r.1);
        Ok(jobs
            .enumerate()
            .map(|(i, (name, conclusion))| ActionsJob {
                id: run * 100 + i as u64,
                name: name.clone(),
                conclusion: Some(conclusion.clone()),
                status: "completed".into(),
            })
            .collect())
    }
    fn log_tail(&self, _job: u64) -> Option<String> {
        None
    }
    fn commit_runs(&self, sha: &str) -> Result<Vec<CommitRun>, String> {
        let runs = self.runs.lock().unwrap();
        Ok(runs
            .iter()
            .map(|r| &r.0)
            .filter(|a| a.sha == sha && a.event == "push")
            .map(|a| CommitRun {
                workflow: a.workflow.clone(),
                path: String::new(),
                event: a.event.clone(),
                status: if a.conclusion.is_some() {
                    "completed"
                } else {
                    "in_progress"
                }
                .into(),
                conclusion: a.conclusion.clone(),
                url: a.url.clone(),
                id: a.id.to_string(),
                attempt: 1,
            })
            .collect())
    }
    fn red_jobs(&self, _run: &str, wf: &str) -> Vec<JobFailure> {
        vec![JobFailure {
            workflow: wf.into(),
            job: "test".into(),
            infra: None,
            log: None,
            url: None,
            ..Default::default()
        }]
    }
}

struct R {
    s: Scratch,
    d: Arc<Daemon>,
    host: Arc<Host>,
}

/// A project with a CI card, claims paused; every diagnosis session plays `turn`.
fn rig(turn: Value) -> R {
    let mut script = happy_script();
    script["steps"]["diagnose"] = json!([turn]);
    let s = Scratch::new("test -f hello.txt", script);
    s.write_project(
        "scratch",
        "test -f hello.txt",
        &format!("diagnose = false\n{CI}"),
    );
    let d = s.start_with(|c| c.owner_names = vec!["brian".into()]);
    let host = Arc::new(Host::default());
    diagcause::set_source(&d, host.clone());
    mason_daemon::attention::pause(&d, "", "claims", "test", 3600).unwrap();
    R { s, d, host }
}

fn silent() -> Value {
    json!([{"sh": "true"}])
}

fn fix_card() -> Value {
    json!({
        "summary": "1. The base is red.",
        "quote": "The red base branch",
        "cause": "code_defect",
        "evidence_lines": ["the base is red"],
        "options": [
            {"label": "Fix it", "recommended": true, "action": "fix", "route_hint": "tasks",
             "route_why": "small", "parts": [{"title": "Fix the base",
             "plan": "change x.rs so the build passes", "files": ["x.rs"], "tests": ["a_test"]}]},
            {"label": "Leave it", "recommended": false, "action": "dismiss", "reason": "known"}]
    })
}

impl R {
    /// A new commit on the base, pushed.
    fn commit(&self, message: &str) -> String {
        sh(
            &self.s.repo,
            &["commit", "-q", "--allow-empty", "-m", message],
        );
        sh(&self.s.repo, &["push", "-q", "origin", "HEAD:main"]);
        sh(&self.s.repo, &["rev-parse", "HEAD"]).trim().to_string()
    }

    /// The host lists one more run, and the watch reads the branch.
    fn run(&self, sha: &str, event: &str, conclusion: Option<&str>, jobs: &[(&str, &str)]) {
        let workflow = if event == "push" { "ci" } else { "full" };
        {
            let mut runs = self.host.runs.lock().unwrap();
            let id = runs.len() as u64 + 1;
            let run = ActionsRun {
                id,
                workflow: workflow.into(),
                sha: sha.into(),
                url: format!("https://github.com/o/r/actions/runs/{id}"),
                created_ms: id * 1000,
                conclusion: conclusion.map(String::from),
                event: event.into(),
            };
            let jobs = jobs
                .iter()
                .map(|(n, c)| (n.to_string(), c.to_string()))
                .collect();
            runs.push((run, jobs));
        }
        let rules = Rules {
            workflows: vec![],
            exclude: vec![],
            gate: None,
            // High enough that the watch files no fix of its own.
            agreement: 100,
            red_ticket_after_ms: u64::MAX,
            max_open_auto: 2,
            freeze_on_gate: false,
            auto_approve: false,
            auto_approve_max: 5,
            auto_revert: false,
            dry_run: true,
            max_reverts_per_day: 1,
        };
        let pid = self.d.project_id_by_name("scratch").unwrap();
        let now = mason_daemon::daemon::now_ms();
        mason_daemon::ci_watch::pass(&self.d, pid, &rules, &*self.host, now).unwrap();
    }

    fn green(&self, sha: &str) {
        self.run(
            sha,
            "push",
            Some("success"),
            &[("test", "success"), ("lint", "success")],
        );
    }

    fn red(&self, sha: &str, jobs: &[(&str, &str)]) {
        self.run(sha, "push", Some("failure"), jobs);
    }

    fn problem(&self) -> Option<ProjectProblem> {
        diagproblem::current(&self.d, "scratch")
            .into_iter()
            .find(|p| p.kind == "red_base")
    }

    fn key(&self) -> String {
        self.problem().expect("the red base is a problem").key
    }

    /// A card that waits for the owner under `key`.
    fn waiting(&self, key: &str) -> u64 {
        let a = json!({"kind": "problem", "key": key, "project": "scratch", "tasks": [],
            "options": [{"label": "Land", "recommended": true, "action": "land_now"}]});
        self.d
            .store
            .add_diagnosis(
                0,
                "problem",
                &a.to_string(),
                "pending",
                mason_daemon::daemon::now_ms(),
                0,
            )
            .unwrap()
    }

    fn rows(&self) -> Vec<mason_store::DiagnosisRow> {
        self.d.store.diagnoses(Some(0)).unwrap()
    }

    fn row(&self, id: u64) -> (String, Value) {
        let row = self.rows().into_iter().find(|r| r.id == id).unwrap();
        (row.status, serde_json::from_str(&row.args).unwrap())
    }

    /// Start a diagnosis of `key` the way MASON does and wait for it to reach `status`.
    fn diagnose(&self, key: &str, status: &str) -> u64 {
        let id = diagproblem::start(&self.d, key, false).unwrap();
        wait_for("the session's end", 180, || {
            self.row(id).0 == status && diagproblem::running_of(&self.d, key).is_none()
        });
        id
    }

    fn refused(&self, key: &str) -> String {
        diagproblem::start(&self.d, key, false).unwrap_err().why
    }
}

#[test]
fn a_landing_while_a_full_run_is_red_keeps_the_problem() {
    let r = rig(silent());
    let a = r.commit("a");
    r.green(&a);
    r.run(&a, "workflow_dispatch", Some("failure"), &[]);
    let b = r.commit("b");
    r.green(&b);
    let key = r.key();
    assert!(key.starts_with(&format!("base:scratch:{a}.")), "{key}");
    // A card stored under the old key, the newest commit of its day.
    let old = r.waiting(&format!("base:scratch:{b}"));
    let c = r.commit("c");
    r.green(&c);
    assert_eq!(r.key(), key);
    r.run(&c, "push", None, &[]);
    let d = r.commit("d");
    r.green(&d);
    assert_eq!(r.key(), key);
    diagproblem::pass(&r.d);
    let (status, args) = r.row(old);
    assert_eq!(
        (status.as_str(), args["key"].as_str()),
        ("pending", Some(key.as_str())),
        "{args}"
    );
}

#[test]
fn a_landing_while_a_push_job_stays_red_keeps_the_problem() {
    let r = rig(silent());
    let a = r.commit("a");
    r.green(&a);
    let b = r.commit("b");
    r.red(&b, &[("test", "failure"), ("lint", "success")]);
    let key = r.key();
    assert!(key.starts_with(&format!("base:scratch:{b}.")), "{key}");
    let card = r.waiting(&key);
    // While the next commit's runs go on, the card keeps waiting.
    let c = r.commit("c");
    r.run(&c, "push", None, &[]);
    diagproblem::pass(&r.d);
    assert_eq!(r.row(card).0, "pending", "{}", r.row(card).1);
    r.red(&c, &[("test", "failure"), ("lint", "failure")]);
    assert_eq!(r.key(), key, "a job added to a known red");
    let facts = diagproblem::gather(&r.d, &key, Some(&*r.host));
    assert!(
        facts.contains(&format!("jobs ci/test, red since {b}")),
        "{facts}"
    );
    assert!(
        facts.contains(&format!("newest push run ({c}) is red")),
        "{facts}"
    );
    // The last job of the first red is green: what is left is another problem.
    let e = r.commit("e");
    r.red(&e, &[("test", "success"), ("lint", "failure")]);
    let next = r.key();
    assert_ne!(next, key);
    assert!(next.starts_with(&format!("base:scratch:{c}.")), "{next}");
}

#[test]
fn a_red_after_a_green_is_a_new_problem() {
    let r = rig(silent());
    let a = r.commit("a");
    r.green(&a);
    let b = r.commit("b");
    r.red(&b, &[("test", "failure")]);
    let first = r.key();
    let card = r.waiting(&first);
    let c = r.commit("c");
    r.green(&c);
    assert!(r.problem().is_none());
    let d = r.commit("d");
    r.red(&d, &[("test", "failure")]);
    assert_ne!(r.key(), first);
    diagproblem::pass(&r.d);
    assert_eq!(r.row(card).0, "dismissed", "{}", r.row(card).1);
}

#[test]
fn a_session_without_a_verdict_is_tried_again() {
    let r = rig(silent());
    let a = r.commit("a");
    r.green(&a);
    let b = r.commit("b");
    r.red(&b, &[("test", "failure")]);
    let key = r.key();
    for _ in 0..diagproblem::PER_KEY {
        r.diagnose(&key, "none");
    }
    assert_eq!(r.refused(&key), diagproblem::SPENT);
    let line = r.problem().unwrap().line;
    assert!(line.ends_with(diagproblem::SPENT), "{line}");
}

#[test]
fn a_fix_that_did_not_help_gets_another_diagnosis_up_to_three() {
    let r = rig(json!([{"call": {"tool": "submit_diagnosis", "args": fix_card()}}]));
    let a = r.commit("a");
    r.green(&a);
    let mut sha = r.commit("b");
    r.red(&sha, &[("test", "failure")]);
    let key = r.key();
    for n in 1..=diagproblem::PER_KEY {
        let id = r.diagnose(&key, "applied");
        let fix = r.row(id).1["fixed"][0].as_u64().expect("a fix task");
        assert!(
            r.refused(&key).contains("diagnosed already"),
            "the fix is open"
        );
        r.d.emit(EventKind::Canceled {
            task: TaskId(fix),
            delete_branch: false,
        })
        .unwrap();
        // The fix has ended, but no red run holds it yet.
        assert!(r.refused(&key).contains("diagnosed already"));
        sha = r.commit(&format!("Merge branch 'mason/scratch/t{fix}'"));
        r.red(&sha, &[("test", "failure")]);
        assert_eq!(r.key(), key);
        let facts = diagproblem::gather(&r.d, &key, Some(&*r.host));
        assert!(facts.contains("Earlier diagnoses"), "{facts}");
        assert!(
            facts.contains(&format!("fix #{fix} (canceled)")),
            "{n}: {facts}"
        );
    }
    assert_eq!(r.refused(&key), diagproblem::SPENT);
    let line = r.problem().unwrap().line;
    assert!(line.ends_with(diagproblem::SPENT), "{line}");
}
