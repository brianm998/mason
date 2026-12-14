// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]

//! s2700 (decision 2475): open debts are settled on their own thread, so a pass of the
//! base-branch CI watch never waits for them. The settling is made to block by a branch ref that
//! is a named pipe: the `git rev-parse` that reads it waits until the test lets go, and the test
//! knows git is waiting when the pipe has a reader. Nothing waits for time to pass.

use crate::support;
use mason_adapters::github::{ActionsJob, ActionsRun};
use mason_core::ci_watch::Rules;
use mason_core::*;
use mason_daemon::ci_watch::{pass, Source};
use mason_daemon::suites;
use mason_daemon::Daemon;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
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
ci_jobs = ["lint"]
"#;

/// The base branch's CI runs as the host reports them.
#[derive(Default)]
struct Ci {
    runs: Mutex<Vec<ActionsRun>>,
    jobs: Mutex<BTreeMap<u64, Vec<ActionsJob>>>,
}

impl Ci {
    /// A run of the `CI` workflow at `sha`, newest first.
    fn put(&self, id: u64, sha: &str, conclusion: &str, jobs: &[(&str, &str)]) {
        self.runs.lock().unwrap().insert(
            0,
            ActionsRun {
                id,
                workflow: "CI".into(),
                sha: sha.into(),
                url: format!("https://github.com/o/r/actions/runs/{id}"),
                created_ms: id * 1000,
                conclusion: Some(conclusion.into()),
                event: "push".into(),
            },
        );
        self.jobs.lock().unwrap().insert(
            id,
            jobs.iter()
                .enumerate()
                .map(|(i, (n, c))| ActionsJob {
                    id: id * 10 + i as u64,
                    name: (*n).into(),
                    conclusion: Some((*c).into()),
                    status: "completed".into(),
                })
                .collect(),
        );
    }
}

impl Source for Ci {
    fn runs(&self, _: &str) -> Result<Vec<ActionsRun>, String> {
        Ok(self.runs.lock().unwrap().clone())
    }
    fn jobs(&self, run: u64) -> Result<Vec<ActionsJob>, String> {
        Ok(self
            .jobs
            .lock()
            .unwrap()
            .get(&run)
            .cloned()
            .unwrap_or_default())
    }
    fn log_tail(&self, _: u64) -> Option<String> {
        Some("FAILED test_x".into())
    }
}

fn rules() -> Rules {
    Rules {
        workflows: vec![],
        exclude: vec![],
        gate: Some("CI/pr-gate".into()),
        agreement: 2,
        red_ticket_after_ms: 3 * 3_600_000,
        max_open_auto: 2,
        freeze_on_gate: true,
        auto_approve: false,
        auto_approve_max: 5,
        auto_revert: false,
        dry_run: true,
        max_reverts_per_day: 1,
    }
}

fn world() -> (Scratch, Arc<Daemon>, ProjectId) {
    let s = Scratch::new("true", happy_script());
    s.push_files(
        &[
            (".mason/mason.toml", DEF),
            ("checks.sh", "echo 1..1\necho 'ok 1 - a'\n"),
        ],
        "setup",
    );
    let d = s.start_with(|c| {
        c.max_concurrent = 0;
        c.debt_interval = std::time::Duration::ZERO;
    });
    let pid = d.project_id_by_name("scratch").unwrap();
    (s, d, pid)
}

fn tip(d: &Arc<Daemon>) -> String {
    let pid = d.project_id_by_name("scratch").unwrap();
    let p = d.project(pid).unwrap().clone();
    mason_landing::git::run(&p.path, &["rev-parse", &p.base_ref()])
        .unwrap()
        .trim()
        .to_string()
}

/// An open `suite:checks` debt of a task that landed `landed` (empty: not known yet).
fn debt(d: &Arc<Daemon>, task: u64, landed: &str) -> u64 {
    let id = d
        .store
        .add_debt(
            task,
            "scratch",
            "suite:checks",
            "owner skipped",
            "brian",
            false,
            0,
        )
        .unwrap();
    if !landed.is_empty() {
        d.store.set_debt_landed(id, landed).unwrap();
    }
    id
}

fn status(d: &Arc<Daemon>, id: u64) -> (String, String) {
    let r = d
        .store
        .debts(None, false)
        .unwrap()
        .into_iter()
        .find(|r| r.id == id)
        .unwrap();
    (r.status, r.how)
}

/// What a debt of a task landed as `landed` is paid with once `checks` is green at that commit.
fn how(base: &str, landed: &str) -> String {
    let short = &landed[..10];
    format!("checks green on {base} at {short} since (base holds the task's commit {short})")
}

/// Make the branch ref of task `task` a named pipe: git reading it waits for a writer to end.
fn pipe_branch(d: &Arc<Daemon>, task: u64) -> PathBuf {
    let pid = d.project_id_by_name("scratch").unwrap();
    let p = d.project(pid).unwrap().clone();
    let r = p
        .path
        .join(".git")
        .join("refs")
        .join("heads")
        .join(p.branch(task));
    std::fs::create_dir_all(r.parent().unwrap()).unwrap();
    nix::unistd::mkfifo(&r, nix::sys::stat::Mode::S_IRWXU).unwrap();
    r
}

#[test]
fn a_ci_watch_pass_does_not_wait_for_debts_being_settled() {
    let (_s, d, pid) = world();
    let tip = tip(&d);
    let base = d.project(pid).unwrap().base.clone();
    // The first debt is the one that blocks: its task's branch is the pipe.
    let blocked = debt(&d, 900, "");
    let fifo = pipe_branch(&d, 900);
    let paid: Vec<u64> = (901..904).map(|t| debt(&d, t, &tip)).collect();

    let ci = Ci::default();
    let (r, ok) = (rules(), &[("pr-gate", "success"), ("lint", "success")]);
    ci.put(1, &format!("{:040}", 1), "success", ok);
    pass(&d, pid, &r, &ci, 10_000).unwrap();
    ci.put(2, &format!("{:040}", 2), "success", ok);
    pass(&d, pid, &r, &ci, 20_000).unwrap();
    assert!(d.store.freezes().unwrap().is_empty());

    // The base goes red at the commit the debts' tasks landed, and `lint` is green there: a
    // green for `checks`. Recording it starts the settling, which stops at the pipe.
    ci.put(
        3,
        &tip,
        "failure",
        &[("pr-gate", "failure"), ("lint", "success")],
    );
    assert!(suites::record_ci_greens(&d, pid, &ci) >= 1);
    // Git is now reading the pipe: opening it for writing without waiting finds the reader.
    let mut writer = None;
    wait_for("the settling to be waiting on git", 60, || {
        writer = nix::fcntl::open(
            &fifo,
            nix::fcntl::OFlag::O_WRONLY | nix::fcntl::OFlag::O_NONBLOCK,
            nix::sys::stat::Mode::empty(),
        )
        .ok();
        writer.is_some()
    });

    // With the settling stuck, the watch still sets the project's freeze.
    pass(&d, pid, &r, &ci, 30_000).unwrap();
    assert_eq!(d.store.freezes().unwrap().len(), 1);
    for id in std::iter::once(&blocked).chain(&paid) {
        assert_eq!(status(&d, *id).0, "open");
    }

    // Let git go: the debts are paid as they always were.
    drop(writer);
    wait_for("the debts to be paid", 60, || {
        paid.iter().all(|id| status(&d, *id).0 == "paid")
    });
    for id in &paid {
        assert_eq!(status(&d, *id).1, how(&base, &tip));
    }
    // The debt of a task that never landed stays open.
    assert_eq!(status(&d, blocked).0, "open");
}

#[test]
fn a_debt_whose_proof_inputs_did_not_change_is_not_looked_at_again() {
    let (_s, d, _pid) = world();
    let tip = tip(&d);
    let base = d
        .project(d.project_id_by_name("scratch").unwrap())
        .unwrap()
        .base
        .clone();
    let id = debt(&d, 910, &tip);
    // No green yet: it stays open, and the next look finds nothing new in what it reads.
    assert_eq!(suites::settle_debts_counting(&d), (0, 0));
    assert_eq!(suites::settle_debts_counting(&d), (0, 1));
    // A green at the landed commit changes what it reads: it is paid, with the same text.
    d.store
        .put_suite_green("scratch", "checks", &tip, 1, 1)
        .unwrap();
    assert_eq!(suites::settle_debts_counting(&d), (1, 0));
    assert_eq!(status(&d, id), ("paid".to_string(), how(&base, &tip)));
}

#[test]
fn settling_pays_the_same_debts_with_the_same_text_when_run_by_hand() {
    let (_s, d, _pid) = world();
    let tip = tip(&d);
    let base = d
        .project(d.project_id_by_name("scratch").unwrap())
        .unwrap()
        .base
        .clone();
    let ids: Vec<u64> = (920..925).map(|t| debt(&d, t, &tip)).collect();
    d.store
        .put_suite_green("scratch", "checks", &tip, 1, 1)
        .unwrap();
    assert_eq!(suites::settle_debts(&d), 5);
    for id in ids {
        assert_eq!(status(&d, id), ("paid".to_string(), how(&base, &tip)));
    }
}
