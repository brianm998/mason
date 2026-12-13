// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 2594: the release gate reads the CI of the sha instead of always "unknown". A scratch
//! project with an origin, the fake provider and a fake CI adapter whose runs the test sets.
//! No network, no clock. The `exit_` tests are run by scripts/exit/s2542.sh.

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

/// A CI that answers with the runs the test set, for any sha.
#[derive(Default)]
struct FakeCi {
    runs: Mutex<Vec<CommitRun>>,
}

impl BuildSystemAdapter for FakeCi {
    fn name(&self) -> &'static str {
        "fake-ci"
    }
    fn capabilities(&self) -> BuildCaps {
        BuildCaps {
            arbitrary_ref: false,
            per_job_results: false,
        }
    }
    fn commit_runs(&self, _sha: &str) -> Result<Vec<CommitRun>, ApiError> {
        Ok(self.runs.lock().unwrap().clone())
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
    fn set(&self, runs: &[(&str, &str, Option<&str>)]) {
        *self.runs.lock().unwrap() = runs
            .iter()
            .map(|(w, st, c)| CommitRun {
                workflow: w.to_string(),
                event: "push".into(),
                status: st.to_string(),
                conclusion: c.map(String::from),
                ..Default::default()
            })
            .collect();
    }
}

/// The daemon's judge, with the fake CI in the adapter's place.
struct ViaFake(Arc<FakeCi>);

impl Judge for ViaFake {
    fn base_red(&self) -> Result<bool, String> {
        Ok(false)
    }
    fn ci(&self, sha: &str) -> Result<Ci, String> {
        self.ci_reading(sha).map(|r| r.ci)
    }
    fn ci_reading(&self, sha: &str) -> Result<CiReading, String> {
        Ok(ci_read::read(Some(&*self.0), &Which::default(), sha))
    }
    fn secret_missing(&self, _t: &Train) -> Result<Option<String>, String> {
        Ok(None)
    }
}

struct T {
    w: W,
    ci: Arc<FakeCi>,
    fake: Arc<FakeRelease>,
}

fn rig() -> T {
    let w = world_cfg(
        "mode = \"direct\"\nwindow = \"30s\"\n",
        &|_| String::new(),
        &|c| {
            c.owner_names = vec!["brian".into()];
        },
    );
    w.s.push_files(
        &[
            (".mason/release.toml", TRAIN),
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
    w.d.release_cmds.set_kit(Some(Kit {
        provider: fake.clone(),
        judge: Arc::new(ViaFake(ci.clone())),
        poll: Duration::from_millis(5),
    }));
    T { w, ci, fake }
}

impl T {
    fn builds(&self) -> usize {
        self.w.d.world().unwrap().releases.len()
    }
    fn start(&self, trigger: Option<&str>) -> Result<serde_json::Value, String> {
        start(
            &self.w.d,
            &StartReq {
                project: "scratch".into(),
                trigger: trigger.map(String::from),
                allow_empty: true,
                ..Default::default()
            },
        )
        .map_err(|r| r.reason)
    }
}

#[test]
fn exit_a_green_sha_passes_the_gate_without_an_override() {
    let t = rig();
    t.fake.script(Scenario::Ready);
    t.ci.set(&[
        ("CI", "completed", Some("success")),
        ("Android CI", "completed", Some("success")),
    ]);
    let v = t.start(None).expect("the gate passes");
    assert_eq!(v["build"], 1, "{v}");
}

#[test]
fn exit_a_red_sha_is_refused_naming_the_run() {
    let t = rig();
    t.ci.set(&[
        ("CI", "completed", Some("success")),
        ("Android CI", "completed", Some("failure")),
    ]);
    let why = t.start(None).expect_err("refused");
    assert!(why.contains("Android CI") && why.contains("red"), "{why}");
}

#[test]
fn exit_an_automatic_start_waits_for_running_ci_without_a_build_number() {
    let t = rig();
    t.fake.script(Scenario::Ready);
    t.ci.set(&[
        ("CI", "completed", Some("success")),
        ("Android CI", "in_progress", None),
    ]);
    let why = t.start(Some("nightly")).expect_err("waits");
    assert!(
        why.contains("waiting") && why.contains("Android CI"),
        "{why}"
    );
    assert_eq!(t.builds(), 0);
    // A manual start gets the gate's own refusal (and spends the number).
    let why = t.start(None).expect_err("refused");
    assert!(why.contains("still running"), "{why}");
    // The run ends green: the next automatic start goes ahead.
    t.ci.set(&[
        ("CI", "completed", Some("success")),
        ("Android CI", "completed", Some("success")),
    ]);
    let v = t.start(Some("nightly")).expect("starts");
    assert!(v["build"].as_u64().unwrap() >= 1, "{v}");
}
