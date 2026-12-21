// SPDX-License-Identifier: GPL-3.0-or-later

//! #2153 (decision 1973): the test-step suites of `.mason/mason.toml` name their CI jobs, so a
//! develop CI run whose mapped jobs all succeeded pays the debts of landed tasks.

use crate::support;
use mason_core::*;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;
use support::*;

const CHECKS: &str = "#!/bin/sh\necho 1..3\necho ok 1 - a\necho ok 2 - b\necho ok 3 - c\n";

fn def(ci_jobs: &str) -> String {
    format!(
        r#"schema = 1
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
on_red = "develop"
max_rounds = 4
next = "land"

[step.land]
type = "landing"
category = "landing"

[suite.checks]
command = "sh checks.sh"
parser = "tap"
min_tests = 3
level = "unit"
ci_jobs = {ci_jobs}
"#
    )
}

fn commit(cmd: &str, msg: &str) -> Value {
    json!([
        {"sh": format!("{cmd} && git add -A && git -c user.name=t -c user.email=t@t commit -qm '{msg}'")},
        {"call": {"tool": "submit_change", "args": {"summary": msg, "head": "$HEAD"}}}
    ])
}

fn world(turns: Vec<Value>, files: &[(&str, &str)], definition: &str) -> Scratch {
    let s = Scratch::new("false", json!({"steps": {"develop": turns}}));
    let mut all: Vec<(&str, &str)> = vec![(".mason/mason.toml", definition)];
    all.extend_from_slice(files);
    s.push_files(&all, "project setup");
    s
}

struct FakeCi {
    sha: String,
    jobs: Vec<(&'static str, &'static str)>,
}

impl mason_daemon::ci_watch::Source for FakeCi {
    fn runs(&self, _: &str) -> Result<Vec<mason_adapters::github::ActionsRun>, String> {
        Ok(vec![mason_adapters::github::ActionsRun {
            id: 7,
            workflow: "ci".into(),
            sha: self.sha.clone(),
            url: String::new(),
            created_ms: 1,
            conclusion: Some("failure".into()),
            event: "workflow_dispatch".into(),
        }])
    }
    fn jobs(&self, _: u64) -> Result<Vec<mason_adapters::github::ActionsJob>, String> {
        Ok(self
            .jobs
            .iter()
            .enumerate()
            .map(|(i, (n, c))| mason_adapters::github::ActionsJob {
                id: i as u64,
                name: n.to_string(),
                conclusion: Some(c.to_string()),
                status: "completed".into(),
            })
            .collect())
    }
    fn log_tail(&self, _: u64) -> Option<String> {
        None
    }
}

fn base_tip(d: &Arc<mason_daemon::Daemon>) -> String {
    let pid = d.project_id_by_name("scratch").unwrap();
    let p = d.project(pid).unwrap().clone();
    mason_landing::git::run(&p.path, &["rev-parse", &p.base_ref()])
        .unwrap()
        .trim()
        .to_string()
}

/// A landed task with an open `step:test` debt and no proof on record.
fn debt_world() -> (Scratch, Arc<mason_daemon::Daemon>, TaskId) {
    let s = world(
        vec![commit("echo hello > hello.txt", "add hello")],
        &[("checks.sh", CHECKS)],
        &def(r#"["exit-scripts (ubuntu-latest, *)", "lint"]"#),
    );
    let d = s.start_with(|c| {
        c.env_retry = Duration::from_millis(200);
        c.debt_interval = Duration::ZERO;
    });
    let t = file_task_as(
        &d,
        "Add hello",
        "Please do it.",
        true,
        TrustSource::Owner,
        false,
    );
    wait_state(&d, t, State::Landed, 120);
    wait_for("the landed task's run to finish", 60, || {
        d.jobs_running() == 0
    });
    let id = d
        .store
        .add_debt(
            t.0,
            "scratch",
            "step:test",
            "owner skipped",
            "brian",
            false,
            0,
        )
        .unwrap();
    d.store.set_debt_landed(id, &base_tip(&d)).unwrap();
    d.store
        .write(|c| {
            c.execute("DELETE FROM suite_green", [])?;
            c.execute("DELETE FROM suite_skip_green", [])?;
            c.execute("DELETE FROM evidence", []).map(|_| ())
        })
        .unwrap();
    (s, d, t)
}

fn open_debts(d: &Arc<mason_daemon::Daemon>, t: TaskId) -> usize {
    d.store
        .debts(Some(t.0), true)
        .unwrap()
        .iter()
        .filter(|x| x.status == "open")
        .count()
}

#[test]
fn a_run_with_every_mapped_job_green_pays_a_step_test_debt_and_names_the_commit() {
    let (_s, d, t) = debt_world();
    let pid = d.project_id_by_name("scratch").unwrap();
    let tip = base_tip(&d);
    let green = FakeCi {
        sha: tip.clone(),
        jobs: vec![
            ("exit-scripts (ubuntu-latest, 1/10)", "success"),
            ("exit-scripts (ubuntu-latest, 2/10)", "success"),
            ("lint", "success"),
            ("monitor-swift", "failure"),
        ],
    };
    assert_eq!(mason_daemon::suites::record_ci_greens(&d, pid, &green), 1);
    // The debt-settle loop pays it (s2700); this pass is the same work, run here.
    // A call made while the loop's pass is in flight returns (0, 0) at once, so poll
    // until a pass has paid the debt.
    wait_for("the green to pay the step:test debt", 60, || {
        mason_daemon::suites::settle_debts(&d);
        open_debts(&d, t) == 0
    });
    assert_eq!(open_debts(&d, t), 0);
    let how = d.store.debts(Some(t.0), false).unwrap()[0].how.clone();
    assert!(how.contains(&tip[..10]), "{how}");
}

#[test]
fn a_red_mapped_job_leaves_the_debt_open() {
    let (_s, d, t) = debt_world();
    let pid = d.project_id_by_name("scratch").unwrap();
    let red = FakeCi {
        sha: base_tip(&d),
        jobs: vec![
            ("exit-scripts (ubuntu-latest, 1/10)", "success"),
            ("exit-scripts (ubuntu-latest, 2/10)", "failure"),
            ("lint", "success"),
        ],
    };
    assert_eq!(mason_daemon::suites::record_ci_greens(&d, pid, &red), 0);
    assert_eq!(open_debts(&d, t), 1);
}

#[test]
fn every_test_step_suite_of_the_mason_project_maps_ci_jobs() {
    let text = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../.mason/mason.toml"
    ))
    .unwrap();
    for name in [
        "cargo-workspace",
        "swift-clients",
        "compose-clients",
        "exit-scripts",
        "fmt",
        "clippy",
    ] {
        let head = format!("[suite.{name}]\n");
        let at = text.find(&head).unwrap_or_else(|| panic!("no {name}"));
        let body = &text[at + head.len()..];
        let end = body.find("\n[").unwrap_or(body.len());
        assert!(
            body[..end].lines().any(|l| l.starts_with("ci_jobs = [")),
            "{name} has no ci_jobs"
        );
    }
}
