// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 3733: a release build in progress when masond restarts is followed again by the new
//! daemon's start, with no owner command. Each test writes the events an earlier daemon would
//! have left, restarts, and waits for states, never for times.

use crate::support::lw::*;
use crate::support::*;
use mason_adapter_api::release_provider::*;
use mason_adapter_api::service::{ApiError, ErrorKind};
use mason_core::*;
use mason_daemon::release_schedule;
use mason_daemon::releases::commands::Kit;
use mason_daemon::releases::githost::Judge;
use mason_daemon::Daemon;
use mason_releases::release_run::Ci;
use mason_releases::Train;
use mason_store::ScheduleRow;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Two trains with no bump, so each has a lock of its own.
const TRAINS: &str = r#"# SPDX-License-Identifier: GPL-3.0-or-later
schema = 1

[[train]]
name = "one"
tag = "one-{version}-{build}"
scope = { paths = ["one/**"] }
provider = "github-actions"
branch_model = "tag-only"
destinations = [{ kind = "github-draft" }]

[train.version]
scheme = "semver"
files = [{ path = "VERSION", pattern = '^(\d+\.\d+\.\d+)$' }]

[train.build]
files = [{ path = "BUILD", pattern = '^(\d+)$' }]

[train.github]
workflows = [{ file = ".github/workflows/release.yml", required = true }]

[train.schedule]
at = "03:30"

[[train]]
name = "two"
tag = "two-{version}-{build}"
scope = { paths = ["two/**"] }
provider = "github-actions"
branch_model = "tag-only"
destinations = [{ kind = "github-draft" }]

[train.version]
scheme = "semver"
files = [{ path = "VERSION", pattern = '^(\d+\.\d+\.\d+)$' }]

[train.build]
files = [{ path = "BUILD", pattern = '^(\d+)$' }]

[train.github]
workflows = [{ file = ".github/workflows/release.yml", required = true }]
"#;

/// A forge that keeps any number of runs: each is going until a test ends it.
#[derive(Default)]
struct Forge {
    runs: Mutex<BTreeMap<String, RunEnd>>,
    /// The runs whose outcome somebody asked for.
    looked: Mutex<BTreeSet<String>>,
    /// The runs dispatched (`start` or `rerun_failed`).
    dispatched: Mutex<u32>,
}

impl Forge {
    fn set(&self, run: &str, end: RunEnd) {
        self.runs.lock().unwrap().insert(run.into(), end);
    }

    fn looked_at(&self, run: &str) -> bool {
        self.looked.lock().unwrap().contains(run)
    }

    fn dispatched(&self) -> u32 {
        *self.dispatched.lock().unwrap()
    }

    fn dispatch(&self) -> Result<RunRef, ApiError> {
        *self.dispatched.lock().unwrap() += 1;
        Err(ApiError::new(ErrorKind::Invalid, "no dispatch here"))
    }
}

impl ReleaseProvider for Forge {
    fn name(&self) -> &'static str {
        "forge"
    }
    fn plan(&self, _r: &ReleaseRef) -> Result<Plan, ApiError> {
        Err(ApiError::new(ErrorKind::Invalid, "no plan"))
    }
    fn start(&self, _r: &ReleaseRef) -> Result<RunRef, ApiError> {
        self.dispatch()
    }
    fn locate(&self, _tag: &str, _sha: &str) -> Result<Option<RunRef>, ApiError> {
        Ok(None)
    }
    fn poll(&self, _run: &RunRef) -> Result<RunSnapshot, ApiError> {
        Err(ApiError::new(ErrorKind::Invalid, "no poll"))
    }
    fn artifacts(&self, _run: &RunRef) -> Result<Vec<Artifact>, ApiError> {
        Ok(vec![])
    }
    fn outcome(&self, run: &RunRef) -> Result<RunEvidence, ApiError> {
        let end = self.runs.lock().unwrap().get(&run.0).copied();
        let end = end.ok_or_else(|| ApiError::new(ErrorKind::NotFound, "no such run"))?;
        self.looked.lock().unwrap().insert(run.0.clone());
        Ok(RunEvidence {
            run: end,
            upload_started: false,
            destinations: vec![],
            draft_complete: false,
        })
    }
    fn rerun_failed(&self, _run: &RunRef) -> Result<RunRef, ApiError> {
        self.dispatch()
    }
    fn cancel(&self, _run: &RunRef) -> Result<bool, ApiError> {
        Ok(false)
    }
    fn resume(&self, _tag: &str) -> Result<Option<RunRef>, ApiError> {
        Ok(None)
    }
    fn create_draft(&self, _r: &ReleaseRef) -> Result<Draft, ApiError> {
        Err(ApiError::new(ErrorKind::Invalid, "no new draft"))
    }
    fn visibility(&self, _tag: &str) -> Result<Visibility, ApiError> {
        Ok(Visibility::Draft)
    }
    fn delete_draft(&self, _tag: &str, _by: DeleteBy) -> Result<(), ApiError> {
        Ok(())
    }
}

struct Green;

impl Judge for Green {
    fn base_red(&self) -> Result<bool, String> {
        Ok(false)
    }
    fn ci(&self, _sha: &str) -> Result<Ci, String> {
        Ok(Ci::Green)
    }
    fn secret_missing(&self, _t: &Train) -> Result<Option<String>, String> {
        Ok(None)
    }
}

fn pid(d: &Daemon) -> ProjectId {
    d.project_id_by_name("scratch").unwrap()
}

fn rig() -> W {
    let w = world_cfg(
        "mode = \"direct\"\nwindow = \"30s\"\n",
        &|_| String::new(),
        &|_| {},
    );
    // A config that does not parse would make the daemon retry for ever and the test hang.
    mason_releases::parse(TRAINS).expect("the trains parse");
    w.s.push_files(
        &[
            (".mason/release.toml", TRAINS),
            ("VERSION", "0.1.0\n"),
            ("BUILD", "0\n"),
        ],
        "release setup",
    );
    sh(&w.s.repo, &["fetch", "-q", "origin"]);
    sh(&w.s.repo, &["update-ref", "refs/heads/main", "origin/main"]);
    sh(&w.s.repo, &["reset", "-q", "--hard", "HEAD"]);
    w
}

/// Build 1 of `train` as an earlier daemon left it: tag pushed, run dispatched, `build` going.
fn left_building(w: &W, train: &str, run: &str) {
    let project = pid(&w.d);
    let base = sh(&w.s.repo, &["rev-parse", "main"]).trim().to_string();
    let emit = |k| {
        w.d.emit(k).unwrap();
    };
    emit(EventKind::ReleaseBuildCreated {
        project,
        train: train.into(),
        build: 1,
        version: "3.0.4".into(),
        tag: format!("{train}-3.0.4-1"),
        base_sha: base.clone(),
        trigger: "test".into(),
        previous_build: None,
        last_public: None,
        landed: 0,
        incoming: 0,
        log_path: String::new(),
    });
    let started = |step: &str| EventKind::ReleaseStepStarted {
        project,
        train: train.into(),
        build: 1,
        step: step.into(),
    };
    for step in ["releasable", "gate", "version", "bump", "push"] {
        emit(started(step));
        emit(EventKind::ReleaseStepDone {
            project,
            train: train.into(),
            build: 1,
            step: step.into(),
        });
    }
    for (step, provider, run_id) in [("push", "git", base.as_str()), ("build", "forge", run)] {
        emit(EventKind::ReleaseProviderRunAttached {
            project,
            train: train.into(),
            build: 1,
            step: step.into(),
            provider: provider.into(),
            run_id: run_id.into(),
            url: String::new(),
        });
    }
    emit(started("build"));
}

/// Stop the daemon and start another over the same store, then give it the forge. The start is
/// the daemon's own: nothing here asks it to follow anything.
fn restart(w: &W, forge: &Arc<Forge>) -> Arc<Daemon> {
    w.d.shut_down();
    let d = w.s.start();
    give(&d, forge);
    d
}

fn give(d: &Daemon, forge: &Arc<Forge>) {
    d.release_cmds.set_kit(Some(Kit {
        provider: forge.clone(),
        judge: Arc::new(Green),
        poll: Duration::from_millis(5),
    }));
}

fn record(d: &Daemon, train: &str) -> BuildRecord {
    d.world()
        .unwrap()
        .releases
        .values()
        .find(|r| r.train == train)
        .cloned()
        .unwrap()
}

fn ended(d: &Daemon, train: &str, outcome: ReleaseOutcome) {
    wait_for(&format!("train {train} to be {outcome:?}"), 120, || {
        record(d, train).outcome == Some(outcome)
    });
}

fn building(d: &Arc<Daemon>) -> bool {
    let project = d.project(pid(d)).unwrap().clone();
    let spec = release_schedule::all_specs(&project)
        .into_iter()
        .find(|s| s.name == "release-one")
        .expect("the train's schedule");
    let row = ScheduleRow {
        name: "scratch/release-one".into(),
        ..Default::default()
    };
    release_schedule::facts(d, &project, &spec, &row, 1, 0)
        .unwrap()
        .building
}

#[test]
fn a_start_records_the_outcome_of_a_run_that_failed_meanwhile_and_raises_its_alert() {
    let w = rig();
    left_building(&w, "one", "run-one");
    let forge = Arc::new(Forge::default());
    forge.set("run-one", RunEnd::Failed);
    // The schedule reads the train through the provider, which the first daemon has none of.
    give(&w.d, &forge);
    assert!(building(&w.d));
    let d = restart(&w, &forge);
    ended(&d, "one", ReleaseOutcome::FailedBeforeUpload);
    let id = record(&d, "one").id.0;
    let key = format!("landing:{}:release:{id}", pid(&d).0);
    wait_for("the release alert", 120, || {
        d.landing().attention().iter().any(|a| a.0 == key)
    });
    assert!(!building(&d));
    assert_eq!(forge.dispatched(), 0);
}

#[test]
fn a_start_follows_a_run_still_going_to_its_end_without_dispatching_another() {
    let w = rig();
    left_building(&w, "one", "run-one");
    let forge = Arc::new(Forge::default());
    forge.set("run-one", RunEnd::Running);
    let d = restart(&w, &forge);
    wait_for("the run to be looked at", 120, || {
        forge.looked_at("run-one")
    });
    assert!(building(&d), "the schedule waits while the build is going");
    forge.set("run-one", RunEnd::Failed);
    ended(&d, "one", ReleaseOutcome::FailedBeforeUpload);
    assert!(!building(&d));
    assert_eq!(forge.dispatched(), 0);
    assert_eq!(d.world().unwrap().releases.len(), 1, "no new build");
}

#[test]
fn a_start_follows_the_open_builds_of_two_trains_at_once() {
    let w = rig();
    left_building(&w, "one", "run-one");
    left_building(&w, "two", "run-two");
    let forge = Arc::new(Forge::default());
    forge.set("run-one", RunEnd::Running);
    forge.set("run-two", RunEnd::Running);
    let d = restart(&w, &forge);
    // Neither run ends before both have been looked at, so neither waited for the other.
    wait_for("both runs to be looked at", 120, || {
        forge.looked_at("run-one") && forge.looked_at("run-two")
    });
    forge.set("run-one", RunEnd::Failed);
    forge.set("run-two", RunEnd::Failed);
    ended(&d, "one", ReleaseOutcome::FailedBeforeUpload);
    ended(&d, "two", ReleaseOutcome::FailedBeforeUpload);
    assert_eq!(forge.dispatched(), 0);
}
