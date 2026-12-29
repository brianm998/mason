// SPDX-License-Identifier: GPL-3.0-or-later

//! Release failures (task 1705, decision 1825): each failure class raises one alert and clears
//! it, and the opt-in release-fix loop files one task for a red build, follows it to landing and
//! starts exactly one new build with the same version and the next build number. The `exit_`
//! test is the one scripts/exit/s2050.sh ran before #3790 deleted it.

use crate::support::release_fake::{FakeRelease, Scenario};
use mason_adapter_api::release_provider::{
    AttemptedRun, DestinationState, FailedJob, ReleaseProvider, RunFailures,
};
use mason_core::*;
use mason_daemon::landing::Landing;
use mason_daemon::releases::accounting::{ProjectSnap, Snap};
use mason_daemon::releases::alerts;
use mason_daemon::releases::fix;
use mason_daemon::releases::runner::*;
use mason_daemon::releases::view::releases_view;
use mason_engine::World;
use mason_releases::failure::FailureClass;
use mason_releases::release_run::Ci;
use mason_releases::{FixConfig, Plan, Scheme, Train};
use mason_store::Store;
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

const PROJECT: ProjectId = ProjectId(1);

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

struct StoreLedger(Arc<Store>);

impl Ledger for StoreLedger {
    fn emit(&self, kind: EventKind) -> Result<(), String> {
        self.0
            .append(Event {
                at: Timestamp(now()),
                kind,
            })
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
    fn world(&self) -> Result<Arc<World>, String> {
        self.0.world().map_err(|e| e.to_string())
    }
}

/// A host with no repository: every step it is asked for succeeds, and the base can be red.
struct Stub {
    red: Mutex<bool>,
}

impl Host for Stub {
    fn base_red(&self) -> Result<bool, String> {
        Ok(*self.red.lock().unwrap())
    }
    fn local_sha(&self) -> Result<String, String> {
        Ok("abc".into())
    }
    fn remote_sha(&self) -> Result<Option<String>, String> {
        Ok(Some("abc".into()))
    }
    fn ci(&self, _sha: &str) -> Result<Ci, String> {
        Ok(Ci::Green)
    }
    fn secret_missing(&self, _t: &Train) -> Result<Option<String>, String> {
        Ok(None)
    }
    fn plan(&self, t: &Train, _w: &World) -> Result<Plan, String> {
        Ok(Plan {
            scheme: Scheme::Semver,
            train: t.name.clone(),
            tag_pattern: t.tag.clone(),
            last_public: None,
            newest: None,
            default_version: Some("1.0.0".into()),
            next_build: 1,
            taken: vec![],
        })
    }
    fn bump_branch(&self, _t: &Train) -> Option<String> {
        None
    }
    fn bump(
        &self,
        _t: &Train,
        _v: &str,
        _b: u64,
        _tag: &str,
        _base: &str,
    ) -> Result<Option<String>, String> {
        Ok(Some("bump".into()))
    }
    fn revert_bump(&self, _c: &str) -> Result<(), String> {
        Ok(())
    }
    fn push_tag(&self, _tag: &str, _sha: &str) -> Result<(), String> {
        Ok(())
    }
    fn delete_tag(&self, _tag: &str) -> Result<(), String> {
        Ok(())
    }
}

struct Rig {
    _tmp: tempfile::TempDir,
    store: Arc<Store>,
    stub: Arc<Stub>,
    fake: Arc<FakeRelease>,
    landing: Landing,
    runner: Runner,
}

fn train(fix: FixConfig) -> Train {
    let mut t = mason_releases::parse(TRAIN).unwrap().trains.remove(0);
    t.fix = fix;
    t
}

fn on(attempts: u32) -> FixConfig {
    FixConfig {
        enabled: true,
        attempts,
    }
}

impl Rig {
    fn new() -> Rig {
        let tmp = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open(tmp.path().join("events.db")).unwrap());
        store
            .append(Event {
                at: Timestamp(now()),
                kind: EventKind::ProjectRegistered {
                    project: PROJECT,
                    name: "scratch".into(),
                },
            })
            .unwrap();
        let stub = Arc::new(Stub {
            red: Mutex::new(false),
        });
        let fake = Arc::new(FakeRelease::new());
        let provider: Arc<dyn ReleaseProvider> = fake.clone();
        let runner = Runner {
            ledger: Arc::new(StoreLedger(store.clone())),
            host: stub.clone(),
            provider,
            locks: Arc::new(Locks::default()),
            poll: Duration::from_millis(5),
            wait: Duration::from_secs(5),
            hook: Arc::new(|_: &str| {}),
            local: None,
        };
        Rig {
            _tmp: tmp,
            store,
            stub,
            fake,
            landing: Landing::default(),
            runner,
        }
    }

    fn world(&self) -> Arc<World> {
        self.store.world().unwrap()
    }

    fn emit(&self, kind: EventKind) {
        self.runner.ledger.emit(kind).unwrap();
    }

    fn job(&self, fix: FixConfig) -> Job {
        Job {
            project: PROJECT,
            train: train(fix),
            trigger: "test".into(),
            version: Some("3.0.4".into()),
            ci_override: None,
            pinned: None,
        }
    }

    fn pass(&self, fix: FixConfig) -> fix::Done {
        let t = train(fix);
        fix::pass(&self.runner, &self.landing, &move |_, _| Some(t.clone())).unwrap()
    }

    fn records(&self) -> Vec<BuildRecord> {
        let mut v: Vec<_> = self.world().releases.values().cloned().collect();
        v.sort_by_key(|r| r.build);
        v
    }

    fn fix_tasks(&self) -> Vec<Task> {
        self.world()
            .tasks
            .values()
            .filter(|t| t.body.contains("release-fix-of:"))
            .cloned()
            .collect()
    }

    fn land(&self, t: &Task) {
        self.emit(EventKind::ClosedNoChange {
            task: t.id,
            reason: "fixed by script".into(),
        });
    }

    /// A build that ended as the scenario says, written straight to the ledger.
    fn inject(
        &self,
        build: u64,
        failing: Option<(&str, &str)>,
        outcome: Option<ReleaseOutcome>,
        cancel: Option<&str>,
    ) -> BuildRecord {
        let train = "scratch".to_string();
        self.emit(EventKind::ReleaseBuildCreated {
            project: PROJECT,
            train: train.clone(),
            build,
            version: "1.0.0".into(),
            tag: format!("v1.0.0-{build}"),
            base_sha: "abc".into(),
            trigger: "test".into(),
            previous_build: None,
            last_public: None,
            landed: 0,
            incoming: 0,
            log_path: String::new(),
        });
        if let Some((step, reason)) = failing {
            self.emit(EventKind::ReleaseStepStarted {
                project: PROJECT,
                train: train.clone(),
                build,
                step: step.into(),
            });
            self.emit(EventKind::ReleaseStepFailed {
                project: PROJECT,
                train: train.clone(),
                build,
                step: step.into(),
                reason: reason.into(),
            });
        }
        if let Some(why) = cancel {
            self.emit(EventKind::ReleaseCancelled {
                project: PROJECT,
                train: train.clone(),
                build,
                reason: why.into(),
            });
        } else if let Some(o) = outcome {
            self.emit(EventKind::ReleaseOutcomeRecorded {
                project: PROJECT,
                train,
                build,
                outcome: o,
                errors: vec![],
            });
        }
        self.records()
            .into_iter()
            .find(|r| r.build == build)
            .unwrap()
    }

    fn alerts(&self) -> Vec<(String, String, String)> {
        self.landing.attention()
    }
}

#[test]
fn the_outcome_names_are_the_documented_ones() {
    assert_eq!(
        ReleaseOutcome::FailedBeforeUpload.name(),
        "failed-before-upload"
    );
    assert_eq!(
        ReleaseOutcome::FailedAfterUpload.name(),
        "failed-after-upload"
    );
}

#[test]
fn a_build_whose_jobs_never_got_a_runner_files_no_fix_task() {
    let rig = Rig::new();
    rig.inject(
        1,
        Some((
            "build",
            "the build run ended Failed: iOS App never got a runner, on attempt 3",
        )),
        Some(ReleaseOutcome::FailedBeforeUpload),
        None,
    );
    let done = rig.pass(on(2));
    assert_eq!(done, fix::Done::default());
    assert!(rig.fix_tasks().is_empty());
}

#[test]
fn each_failure_class_raises_an_alert_and_clearing_removes_it() {
    use ReleaseOutcome as O;
    let cases = [
        (
            FailureClass::GateRefused,
            Some(("gate", "base is red")),
            Some(O::FailedBeforeUpload),
            None,
        ),
        (
            FailureClass::BuildRed,
            Some(("build", "the build run ended Failed")),
            Some(O::FailedBeforeUpload),
            None,
        ),
        (
            FailureClass::Signing,
            Some(("build", "codesign failed")),
            Some(O::FailedBeforeUpload),
            None,
        ),
        (
            FailureClass::Upload,
            Some(("destinations", "testflight is Failed")),
            Some(O::FailedAfterUpload),
            None,
        ),
        (
            FailureClass::StoreTimeout,
            Some(("destinations", "the store timed out processing")),
            Some(O::Unconfirmed),
            None,
        ),
        (
            FailureClass::Unconfirmed,
            Some(("build", "not seen to end")),
            Some(O::Unconfirmed),
            None,
        ),
        (FailureClass::Cancelled, None, None, Some("owner cancelled")),
    ];
    // A cancelled build is the owner's own doing: it has a class and no alert.
    for (i, (class, failing, outcome, cancel)) in cases.into_iter().enumerate() {
        let rig = Rig::new();
        let r = rig.inject(1, failing, outcome, cancel);
        assert_eq!(alerts::class_of(&r), Some(class), "case {i}");
        alerts::sync(&rig.world(), &rig.landing);
        if class == FailureClass::Cancelled {
            assert!(rig.alerts().is_empty(), "{:?}", rig.alerts());
            continue;
        }
        let want = format!("landing:1:release:{}", r.id.0);
        let got = rig.alerts();
        let a = got
            .iter()
            .find(|a| a.0 == want)
            .unwrap_or_else(|| panic!("case {i}: {got:?}"));
        assert_eq!(a.1, "release");
        assert!(a.2.contains(class.sentence()), "{}", a.2);
        assert!(a.2.contains(class.name()), "{}", a.2);
        // Syncing again changes nothing.
        alerts::sync(&rig.world(), &rig.landing);
        assert_eq!(rig.alerts().len(), 1);
        // The owner discards the build: the alert goes.
        rig.emit(EventKind::ReleaseVisibilityChanged {
            project: PROJECT,
            train: "scratch".into(),
            build: 1,
            visibility: ReleaseVisibility::Discarded,
            observed: "discarded".into(),
        });
        alerts::sync(&rig.world(), &rig.landing);
        assert!(rig.alerts().is_empty(), "case {i}");
    }
}

#[test]
fn a_ready_build_has_no_alert_and_a_later_ready_one_clears_it() {
    let rig = Rig::new();
    rig.inject(
        1,
        Some(("build", "red")),
        Some(ReleaseOutcome::FailedBeforeUpload),
        None,
    );
    alerts::sync(&rig.world(), &rig.landing);
    assert_eq!(rig.alerts().len(), 1);
    rig.inject(2, None, Some(ReleaseOutcome::Ready), None);
    alerts::sync(&rig.world(), &rig.landing);
    assert!(rig.alerts().is_empty());
}

#[test]
fn nine_failed_builds_leave_one_alert_and_only_a_ready_one_or_a_discard_clears_it() {
    let rig = Rig::new();
    let red = Some((
        "build",
        "the build run ended Failed: iOS App: never got a runner",
    ));
    let mut last = None;
    for build in 1..=9 {
        last = Some(rig.inject(build, red, Some(ReleaseOutcome::FailedBeforeUpload), None));
        alerts::sync(&rig.world(), &rig.landing);
    }
    let last = last.unwrap();
    let got = rig.alerts();
    assert_eq!(got.len(), 1, "{got:?}");
    assert_eq!(got[0].0, format!("landing:1:release:{}", last.id.0));
    let line = got[0].2.lines().next().unwrap().to_string();
    assert!(
        line.ends_with("build 9 failed: iOS App never got a runner"),
        "{line}"
    );
    // A build that is running, and one that is cancelled, leave it as it is.
    rig.inject(10, None, None, None);
    alerts::sync(&rig.world(), &rig.landing);
    assert_eq!(rig.alerts(), got);
    rig.inject(11, None, None, Some("owner cancelled"));
    alerts::sync(&rig.world(), &rig.landing);
    assert_eq!(rig.alerts(), got);
    // Discarding the failed build clears it and raises no older one.
    rig.emit(EventKind::ReleaseVisibilityChanged {
        project: PROJECT,
        train: "scratch".into(),
        build: 9,
        visibility: ReleaseVisibility::Discarded,
        observed: "discarded".into(),
    });
    alerts::sync(&rig.world(), &rig.landing);
    assert!(rig.alerts().is_empty(), "{:?}", rig.alerts());
}

#[test]
fn a_failure_run_again_into_the_same_tag_stays_on_the_card_with_its_reason() {
    let rig = Rig::new();
    let r = rig.inject(
        1,
        Some(("destinations", "testflight is Failed")),
        Some(ReleaseOutcome::FailedAfterUpload),
        None,
    );
    alerts::sync(&rig.world(), &rig.landing);
    for step in ["build", alerts::RETRY_MARK] {
        rig.emit(EventKind::ReleaseProviderRunAttached {
            project: PROJECT,
            train: "scratch".into(),
            build: 1,
            step: step.into(),
            provider: "fake".into(),
            run_id: "7".into(),
            url: String::new(),
        });
    }
    rig.emit(EventKind::ReleaseStepStarted {
        project: PROJECT,
        train: "scratch".into(),
        build: 1,
        step: "destinations".into(),
    });
    let w = rig.world();
    let cur = alerts::current_failure(&w, PROJECT, "scratch").expect("it stands");
    assert_eq!(cur.id, r.id);
    assert!(!cur.finished());
    let line = alerts::card_line(&w, &rig.landing, cur, now());
    assert!(line.contains("testflight is Failed"), "{line}");
}

#[test]
fn a_failed_run_records_its_jobs_and_a_job_of_its_own_is_still_fixed() {
    let rig = Rig::new();
    rig.fake.script(Scenario::FailedBeforeUpload);
    rig.fake.set_failures(RunFailures {
        runs: vec![AttemptedRun {
            id: "900".into(),
            attempt: 1,
            failed: vec![
                FailedJob {
                    name: "iOS App".into(),
                    infra: Some("never got a runner".into()),
                    ..FailedJob::default()
                },
                FailedJob {
                    name: "Server".into(),
                    infra: None,
                    ..FailedJob::default()
                },
            ],
        }],
    });
    rig.runner.start(&rig.job(on(2))).unwrap();
    let r = rig.records().pop().unwrap();
    // Task 4334: the job that failed of its own is named first, whatever GitHub's order.
    let why = "the build run ended Failed: Server: failed; iOS App: never got a runner";
    let step = r.steps.iter().find(|s| s.name == "build").unwrap();
    assert_eq!(step.reason, why);
    let line = alerts::line(&rig.world(), &r);
    assert!(
        line.ends_with("failed: Server failed, iOS App never got a runner"),
        "{line}"
    );
    assert_eq!(rig.pass(on(2)).filed.len(), 1);
}

/// The Releases card of the rig's one train.
fn card(w: &World) -> mason_protocol::TrainReleases {
    let mut snap = ProjectSnap::default();
    snap.trains.insert(
        "scratch".into(),
        Snap {
            public_tag: None,
            build_tag: None,
            account: Default::default(),
            plan: None,
        },
    );
    releases_view(w, "scratch", Some(snap)).trains.remove(0)
}

/// Task 3758, the shape of djukebox build 16: one upload finished, the other jobs did not.
#[test]
fn the_card_says_what_a_failed_build_shipped_until_a_retry_is_ready() {
    let rig = Rig::new();
    rig.fake.script(Scenario::FailedAfterUpload);
    rig.fake
        .set_destinations(&[("Mac App Store", DestinationState::Confirmed)]);
    let job = |name: &str, infra: Option<&str>| FailedJob {
        name: name.into(),
        infra: infra.map(String::from),
        ..FailedJob::default()
    };
    let failed = |attempt, failed| RunFailures {
        runs: vec![AttemptedRun {
            id: "900".into(),
            attempt,
            failed,
        }],
    };
    rig.fake.set_failures(failed(
        1,
        vec![
            job("iOS App", Some("never got a runner")),
            job(".dmg", None),
            job("Server", Some("never got a runner")),
        ],
    ));
    rig.runner.start(&rig.job(FixConfig::default())).unwrap();
    let build = rig.records().pop().unwrap();
    let t = card(&rig.world());
    let f = t.failure.expect("a failure");
    assert_eq!(f.build.as_ref().unwrap().id, build.id.0);
    assert_eq!(f.outcome, "failed-after-upload");
    assert!(f.line.contains("build 1 failed after upload"), "{}", f.line);
    assert_eq!(f.uploaded, ["Mac App Store"]);
    assert_eq!(f.not_uploaded, ["iOS App", ".dmg", "Server"]);
    assert!(f.not_known.is_empty(), "{:?}", f.not_known);
    assert!(f.ended_ms > 0);
    assert_eq!(t.drafts.unwrap().count, 0);

    // A newer build that is running leaves the line.
    rig.inject(2, None, None, None);
    let t = card(&rig.world());
    assert_eq!(t.phase, "running");
    assert_eq!(t.failure.unwrap().build.unwrap().build, 1);
    rig.emit(EventKind::ReleaseCancelled {
        project: PROJECT,
        train: "scratch".into(),
        build: 2,
        reason: "owner".into(),
    });

    // The failed jobs run again and succeed: nothing is left unfinished on record.
    rig.fake.script_attempt(Scenario::Ready, failed(2, vec![]));
    rig.runner.retry(&rig.job(FixConfig::default()), 1).unwrap();
    let r = rig.records().remove(0);
    assert_eq!(r.outcome, Some(ReleaseOutcome::Ready), "{r:?}");
    for s in r.steps.iter().filter(|s| s.name.starts_with("job:")) {
        assert_eq!(s.state, ReleaseStepState::Done, "{}", s.name);
    }
    assert!(card(&rig.world()).failure.is_none());
}

#[test]
fn with_fix_off_a_red_build_files_nothing() {
    let rig = Rig::new();
    rig.fake.script(Scenario::FailedBeforeUpload);
    let f = rig.runner.start(&rig.job(FixConfig::default())).unwrap();
    assert_eq!(f.outcome, ReleaseOutcome::FailedBeforeUpload);
    assert_eq!(rig.pass(FixConfig::default()), fix::Done::default());
    assert!(rig.fix_tasks().is_empty());
}

#[test]
fn a_gate_red_files_a_fix_task_too() {
    let rig = Rig::new();
    *rig.stub.red.lock().unwrap() = true;
    let f = rig.runner.start(&rig.job(on(2))).unwrap();
    assert_eq!(f.outcome, ReleaseOutcome::FailedBeforeUpload);
    assert_eq!(rig.pass(on(2)).filed.len(), 1);
}

#[test]
fn a_red_build_files_one_task_and_a_second_pass_files_none() {
    let rig = Rig::new();
    rig.fake.script(Scenario::FailedBeforeUpload);
    rig.runner.start(&rig.job(on(2))).unwrap();
    let done = rig.pass(on(2));
    assert_eq!(done.filed.len(), 1);
    assert!(done.started.is_empty());
    assert_eq!(rig.pass(on(2)), fix::Done::default());
    let tasks = rig.fix_tasks();
    assert_eq!(tasks.len(), 1);
    assert!(
        tasks[0].body.contains("the build run ended Failed"),
        "{}",
        tasks[0].body
    );
    assert_eq!(rig.records().len(), 1);
}

/// The whole loop.
#[test]
fn exit_the_filed_task_lands_and_one_new_build_starts_with_the_next_number() {
    let rig = Rig::new();
    rig.fake.script(Scenario::FailedBeforeUpload);
    rig.runner.start(&rig.job(on(2))).unwrap();
    assert_eq!(rig.pass(on(2)).filed.len(), 1);
    // While the task is open, nothing is built.
    assert!(rig.pass(on(2)).started.is_empty());
    assert_eq!(rig.records().len(), 1);
    rig.land(&rig.fix_tasks()[0]);
    rig.fake.script(Scenario::Ready);
    let done = rig.pass(on(2));
    assert_eq!(done.started, vec![2]);
    assert!(rig.pass(on(2)).started.is_empty());
    let recs = rig.records();
    assert_eq!(recs.len(), 2, "exactly one new build");
    assert_eq!(recs[1].build, recs[0].build + 1);
    assert_eq!(recs[1].version, recs[0].version);
    assert_eq!(recs[1].outcome, Some(ReleaseOutcome::Ready));
    assert_eq!(recs[1].trigger, format!("release-fix:{}", recs[0].id.0));
    // The first build's alert is gone and the loop filed no second task.
    alerts::sync(&rig.world(), &rig.landing);
    assert!(rig.alerts().is_empty(), "{:?}", rig.alerts());
    assert_eq!(rig.fix_tasks().len(), 1);
    println!("release-fix builds: {}", recs.len());
}

#[test]
fn the_cap_stops_further_builds_with_an_alert() {
    let rig = Rig::new();
    rig.fake.script(Scenario::FailedBeforeUpload);
    rig.runner.start(&rig.job(on(2))).unwrap();
    for expect in [2u64, 3] {
        assert_eq!(rig.pass(on(2)).filed.len(), 1);
        let t = rig.fix_tasks().pop().unwrap();
        rig.land(&t);
        assert_eq!(rig.pass(on(2)).started, vec![expect]);
    }
    // Build 3 is red too and two fix builds were used: it stops.
    let done = rig.pass(on(2));
    assert!(done.filed.is_empty() && done.started.is_empty());
    assert_eq!(done.stopped.len(), 1);
    assert_eq!(rig.records().len(), 3);
    assert_eq!(rig.fix_tasks().len(), 2);
    let last = rig.records().pop().unwrap();
    let stop = format!("landing:1:release-fix:{}", last.id.0);
    assert!(
        rig.alerts()
            .iter()
            .any(|a| a.0 == stop && a.2.contains("stopped")),
        "{:?}",
        rig.alerts()
    );
    // Passing again builds nothing more.
    rig.pass(on(2));
    assert_eq!(rig.records().len(), 3);
}

#[test]
fn a_canceled_fix_task_stops_the_loop() {
    let rig = Rig::new();
    rig.fake.script(Scenario::FailedBeforeUpload);
    rig.runner.start(&rig.job(on(2))).unwrap();
    rig.pass(on(2));
    let t = rig.fix_tasks().pop().unwrap();
    rig.emit(EventKind::Canceled {
        task: t.id,
        delete_branch: false,
    });
    let done = rig.pass(on(2));
    assert_eq!(done.stopped.len(), 1);
    assert_eq!(rig.records().len(), 1);
}

#[test]
fn the_release_fix_task_is_urgent_and_carries_both_markers() {
    let rig = Rig::new();
    rig.fake.script(Scenario::FailedBeforeUpload);
    rig.runner.start(&rig.job(on(2))).unwrap();
    rig.pass(on(2));
    let tasks = rig.fix_tasks();
    assert_eq!(tasks.len(), 1);
    assert_eq!(tasks[0].priority, Priority::Urgent);
    assert!(tasks[0].body.contains("release-fix-of:"));
    let rec = &rig.records()[0];
    assert_eq!(
        mason_daemon::redfix::signature_of(&tasks[0].body),
        Some(format!("release:{}@{}", rec.train, rec.build).as_str())
    );
    assert!(mason_daemon::redfix::is_red_fix(&tasks[0]));
}
