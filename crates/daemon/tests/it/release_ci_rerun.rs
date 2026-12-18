// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 2804: the release gate reruns a base-branch CI run whose only red jobs never got a
//! runner, once per attempt, and waits for it. A scratch project with an origin, the fake
//! provider and a fake CI adapter that counts the reruns. No network, no clock. The `exit_`
//! tests are run by scripts/exit/s2809.sh.

use crate::support::lw::*;
use crate::support::release_fake::{FakeRelease, Scenario};
use crate::support::*;
use mason_adapter_api::service::*;
use mason_daemon::releases::ci_read::{self, CiReading, Which};
use mason_daemon::releases::commands::{start, Kit, StartReq};
use mason_daemon::releases::githost::Judge;
use mason_releases::release_run::Ci;
use mason_releases::Train;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const TRAIN: &str = r#"# SPDX-License-Identifier: GPL-3.0-or-later
schema = 1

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
workflows = [{ file = ".github/workflows/release.yml", required = true }]
"#;

/// A CI with one red run (id 4242) whose jobs the test sets; a rerun is counted and makes the
/// run attempt 2, in progress.
#[derive(Default)]
struct FakeCi {
    run: Mutex<CommitRun>,
    jobs: Mutex<Vec<JobFailure>>,
    reruns: Mutex<Vec<String>>,
}

impl BuildSystemAdapter for FakeCi {
    fn name(&self) -> &'static str {
        "fake-ci"
    }
    fn capabilities(&self) -> BuildCaps {
        BuildCaps {
            arbitrary_ref: false,
            per_job_results: true,
        }
    }
    fn commit_runs(&self, _sha: &str) -> Result<Vec<CommitRun>, ApiError> {
        Ok(vec![self.run.lock().unwrap().clone()])
    }
    fn red_jobs(&self, _run: &str, _wf: &str) -> Result<Vec<JobFailure>, ApiError> {
        Ok(self.jobs.lock().unwrap().clone())
    }
    fn rerun_failed_jobs(&self, run: &str) -> Result<(), ApiError> {
        self.reruns.lock().unwrap().push(run.into());
        let mut r = self.run.lock().unwrap();
        r.attempt = 2;
        r.status = "in_progress".into();
        r.conclusion = None;
        Ok(())
    }
    fn trigger(&self, _r: &str, sha: &str) -> Result<String, ApiError> {
        Ok(sha.into())
    }
    fn status(&self, _run: &str) -> Result<CiState, ApiError> {
        Ok(CiState::Pending)
    }
    fn doctor(&self, _repo: &Path) -> Vec<Problem> {
        vec![]
    }
}

impl FakeCi {
    fn red(&self, jobs: Vec<JobFailure>) {
        *self.run.lock().unwrap() = CommitRun {
            workflow: "CI".into(),
            event: "push".into(),
            status: "completed".into(),
            conclusion: Some("cancelled".into()),
            id: "4242".into(),
            attempt: 1,
            ..Default::default()
        };
        *self.jobs.lock().unwrap() = jobs;
    }
    fn reruns(&self) -> usize {
        self.reruns.lock().unwrap().len()
    }
}

fn job(name: &str, infra: Option<&str>) -> JobFailure {
    JobFailure {
        workflow: "CI".into(),
        job: name.into(),
        infra: infra.map(String::from),
        log: None,
        url: None,
    }
}

/// The daemon's judge, with the fake CI in the adapter's place and a record of its own.
struct ViaFake(Arc<FakeCi>, ci_read::Requested);

impl Judge for ViaFake {
    fn base_red(&self) -> Result<bool, String> {
        Ok(false)
    }
    fn ci(&self, sha: &str) -> Result<Ci, String> {
        self.ci_reading(sha).map(|r| r.ci)
    }
    fn ci_reading(&self, sha: &str) -> Result<CiReading, String> {
        Ok(ci_read::read_rerunning(
            Some(&*self.0),
            &Which::default(),
            sha,
            &self.1,
        ))
    }
    fn secret_missing(&self, _t: &Train) -> Result<Option<String>, String> {
        Ok(None)
    }
}

struct T {
    w: W,
    ci: Arc<FakeCi>,
}

fn rig() -> T {
    rig_with(TRAIN)
}

/// The same rig with its own train file.
fn rig_with(train: &str) -> T {
    let w = world_cfg(
        "mode = \"direct\"\nwindow = \"30s\"\n",
        &|_| String::new(),
        &|c| {
            c.owner_names = vec!["brian".into()];
        },
    );
    w.s.push_files(
        &[
            (".mason/release.toml", train),
            ("VERSION", "0.1.0\n"),
            ("BUILD", "0\n"),
        ],
        "release setup",
    );
    sh(&w.s.repo, &["fetch", "-q", "origin"]);
    sh(&w.s.repo, &["update-ref", "refs/heads/main", "origin/main"]);
    sh(&w.s.repo, &["reset", "-q", "--hard", "HEAD"]);
    let ci = Arc::new(FakeCi::default());
    let fake = Arc::new(FakeRelease::new());
    fake.script(Scenario::Ready);
    w.d.release_cmds.set_kit(Some(Kit {
        provider: fake,
        judge: Arc::new(ViaFake(ci.clone(), Default::default())),
        poll: Duration::from_millis(5),
    }));
    T { w, ci }
}

impl T {
    fn start(&self) -> Result<serde_json::Value, String> {
        start(
            &self.w.d,
            &StartReq {
                project: "scratch".into(),
                allow_empty: true,
                ..Default::default()
            },
        )
        .map_err(|r| r.reason)
    }
}

#[test]
fn exit_an_infra_only_red_is_rerun_once_and_the_gate_waits() {
    // A bound of 0 stops at the first reading, which carries the rerun's own reason.
    let t = rig_with(&format!("{TRAIN}\n[train.ci_wait]\nmax_minutes = 0\n"));
    t.ci.red(vec![job("macOS App", Some("never got a runner"))]);
    let why = t.start().expect_err("waits for the rerun");
    assert!(why.contains("waiting: CI rerunning"), "{why}");
    assert!(why.contains("macOS App never got a runner"), "{why}");
    assert_eq!(t.ci.reruns(), 1);
    // The same attempt is never rerun twice, even if asked again.
    let _ = t.start();
    assert_eq!(t.ci.reruns(), 1);
}

#[test]
fn exit_a_second_infra_red_stays_red_with_the_reason() {
    let t = rig();
    t.ci.red(vec![job("macOS App", Some("never got a runner"))]);
    let _ = t.start();
    assert_eq!(t.ci.reruns(), 1);
    // The attempt ends red again for the same reason.
    {
        let mut r = t.ci.run.lock().unwrap();
        r.status = "completed".into();
        r.conclusion = Some("cancelled".into());
    }
    let why = t.start().expect_err("refused");
    assert!(
        why.contains("red") && why.contains("macOS App never got a runner"),
        "{why}"
    );
    assert!(why.contains("attempt 2"), "{why}");
    assert_eq!(t.ci.reruns(), 1);
}

#[test]
fn exit_a_real_failure_is_red_and_never_rerun() {
    let t = rig();
    t.ci.red(vec![
        job("macOS App", Some("never got a runner")),
        job("unit", None),
    ]);
    let why = t.start().expect_err("refused");
    assert!(why.contains("red"), "{why}");
    assert_eq!(t.ci.reruns(), 0);
}
