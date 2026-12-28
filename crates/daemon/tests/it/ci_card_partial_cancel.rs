// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 3742: the CI card leaves out a cancelled run that did not fail, and a release train's
//! workflows, and judges the rest. The release gate's `judge_runs` still counts a cancelled run
//! as red. No timing is asserted.

use crate::support;
use mason_adapter_api::service::CommitRun;
use mason_adapters::github::{ActionsJob, ActionsRun};
use mason_core::ci_watch::Rules;
use mason_daemon::ci_watch::{pass, Source};
use mason_daemon::releases::ci_read::{judge_runs, Which};
use mason_daemon::views::Ctx;
use mason_protocol::{CiStatus, ViewKind};
use mason_releases::release_run::Ci;
use support::lw::*;

const CFG: &str =
    "window = \"1s\"\nmax_size = 10\n[[tier]]\nname = \"batch\"\nsuites = [\"alpha\"]\n";
const CI_TOML: &str = "[ci]\nkind = \"command\"\ntrigger = \"true\"\nstatus = \"true\"\ncancel = \"true\"\npoll_s = 100000\ntimeout_s = 120\n";
const SHA: &str = "014ddf913c0000000000000000000000000000ab";
const TRAIN: &str = r#"schema = 1

[[train]]
name = "scratch"
tag = "v{version}-{build}"
provider = "github-actions"
destinations = [{ kind = "github-draft" }]

[train.version]
scheme = "semver"
files = [{ path = "VERSION", pattern = '^(\d+\.\d+\.\d+)$' }]

[train.build]
files = [{ path = "BUILD", pattern = '^(\d+)$' }]

[train.github]
workflows = [{ file = ".github/workflows/macos-testflight.yml", required = true }]
"#;

/// One newest push commit; `job` is the conclusion of the one job of every run.
struct Host {
    runs: Vec<CommitRun>,
    job: &'static str,
    timeout: bool,
}

impl Source for Host {
    fn runs(&self, _branch: &str) -> Result<Vec<ActionsRun>, String> {
        Ok(vec![ActionsRun {
            id: 1,
            workflow: "CI".into(),
            sha: SHA.into(),
            url: String::new(),
            created_ms: 1000,
            conclusion: Some("success".into()),
            event: "push".into(),
        }])
    }
    fn jobs(&self, _run: u64) -> Result<Vec<ActionsJob>, String> {
        Ok(vec![ActionsJob {
            id: 7,
            name: "j".into(),
            conclusion: Some(self.job.into()),
            status: "completed".into(),
        }])
    }
    fn log_tail(&self, _job: u64) -> Option<String> {
        None
    }
    fn annotations(&self, _job: u64) -> Option<String> {
        self.timeout
            .then(|| "The job has exceeded the maximum execution time of 60m0s".to_string())
    }
    fn commit_runs(&self, _sha: &str) -> Result<Vec<CommitRun>, String> {
        Ok(self.runs.clone())
    }
}

fn run(wf: &str, file: &str, conclusion: &str, id: &str) -> CommitRun {
    CommitRun {
        workflow: wf.into(),
        path: format!(".github/workflows/{file}"),
        event: "push".into(),
        status: "completed".into(),
        conclusion: Some(conclusion.into()),
        url: format!("https://github.com/o/r/actions/runs/{id}"),
        id: id.into(),
        attempt: 1,
    }
}

fn green_and_cancelled() -> Vec<CommitRun> {
    vec![
        run("mason-cache", "cache.yml", "cancelled", "1"),
        run("CI", "ci.yml", "success", "2"),
    ]
}

fn read(files: &[(&str, &str)], host: Host) -> CiStatus {
    let w = world_with(CFG, &|_| CI_TOML.to_string(), files);
    let rules = Rules {
        workflows: vec![],
        exclude: vec![],
        gate: None,
        agreement: 2,
        red_ticket_after_ms: 3 * 3_600_000,
        max_open_auto: 2,
        freeze_on_gate: false,
        auto_approve: false,
        auto_approve_max: 5,
        auto_revert: false,
        dry_run: true,
        max_reverts_per_day: 1,
    };
    let pid = w.d.project_id_by_name("scratch").unwrap();
    pass(&w.d, pid, &rules, &host, mason_daemon::daemon::now_ms()).unwrap();
    let world = w.d.world().unwrap();
    match Ctx::new(&w.d, &world)
        .view(ViewKind::Projects, "", 0, "", 0, 0)
        .and_then(|v| v.body)
    {
        Some(mason_protocol::view::Body::Projects(mut p)) => {
            p.cards.remove(0).ci.expect("a ci field")
        }
        other => panic!("no projects view: {other:?}"),
    }
}

#[test]
fn a_cancelled_run_beside_green_ones_is_not_red() {
    let c = read(
        &[],
        Host {
            runs: green_and_cancelled(),
            job: "cancelled",
            timeout: false,
        },
    );
    assert_eq!(c.state, "green", "{}", c.line);
    assert_eq!(
        c.line,
        "CI green on 014ddf9 (left out, cancelled with no failed or timed-out job: mason-cache)"
    );
    assert!(c.url.ends_with("/2"), "{}", c.url);
}

#[test]
fn a_cancelled_run_with_a_timed_out_job_is_red() {
    let c = read(
        &[],
        Host {
            runs: green_and_cancelled(),
            job: "cancelled",
            timeout: true,
        },
    );
    assert_eq!(c.state, "red", "{}", c.line);
    assert_eq!(c.line, "CI red: mason-cache failed");
}

#[test]
fn a_cancelled_run_with_a_failed_job_is_red() {
    let c = read(
        &[],
        Host {
            runs: green_and_cancelled(),
            job: "failure",
            timeout: false,
        },
    );
    assert_eq!(c.state, "red", "{}", c.line);
    assert_eq!(c.line, "CI red: mason-cache failed");
}

#[test]
fn a_release_trains_run_is_not_the_branchs_ci() {
    let c = read(
        &[
            (".mason/release.toml", TRAIN),
            ("VERSION", "0.1.0\n"),
            ("BUILD", "0\n"),
        ],
        Host {
            runs: vec![
                run("CI", "ci.yml", "success", "1"),
                run("macOS TestFlight", "macos-testflight.yml", "failure", "2"),
            ],
            job: "failure",
            timeout: false,
        },
    );
    assert_eq!(c.state, "green", "{}", c.line);
    assert_eq!(
        c.line,
        "CI green on 014ddf9 (left out, release workflows: macOS TestFlight)"
    );
}

#[test]
fn the_release_judge_still_counts_cancelled_as_red() {
    let judged = judge_runs(&green_and_cancelled(), &Which::default());
    assert_eq!(judged.ci, Ci::Red);
    assert_eq!(judged.why, "failed (mason-cache)");
}
