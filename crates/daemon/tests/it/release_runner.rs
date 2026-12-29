// SPDX-License-Identifier: GPL-3.0-or-later

//! The release runner (task 1695, decision 1791) over a scratch repository with an origin, a
//! real event store and the fake provider: every gate, cleanup before and after upload, retry,
//! resume from the replayed log, `create_draft`, and (the `exit_` tests, run by
//! scripts/exit/s1801.sh) each injected failure point including `kill -9` mid-build.

use crate::support::release_fake::{FakeRelease, Scenario};
use mason_adapter_api::release_provider::{
    AttemptedRun, FailedJob, ReleaseProvider, ReleaseRef, RunFailures, Visibility,
    NEVER_GOT_A_RUNNER,
};
use mason_adapter_api::service::ErrorKind;
use mason_core::*;
use mason_daemon::releases::ci_read::CiReading;
use mason_daemon::releases::githost::{GitHost, Judge};
use mason_daemon::releases::lost::{Followed, Probe, Warning, Watch};
use mason_daemon::releases::runner::*;
use mason_engine::World;
use mason_landing::git;
use mason_releases::release_run::Ci;
use mason_releases::{Plan, Train};
use mason_store::Store;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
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

pub(crate) const PROJECT: ProjectId = ProjectId(1);
const MINUTE: u64 = 60_000;
/// Where the fake clock starts.
const START: u64 = 1_800_000_000_000;

pub(crate) fn gi(dir: &Path, args: &[&str]) -> String {
    git::run(dir, args).unwrap_or_else(|e| panic!("{e}"))
}

pub(crate) fn now() -> u64 {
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

pub(crate) struct Stub {
    red: Mutex<bool>,
    ci: Mutex<Ci>,
    secret: Mutex<Option<String>>,
    logs: Mutex<Option<PathBuf>>,
    on_ci: Mutex<Option<Box<dyn Fn() + Send>>>,
    /// Scripted readings (task 3060): each look takes the next; none left, `ci` answers.
    readings: Mutex<std::collections::VecDeque<CiReading>>,
    reads: Mutex<u32>,
}

impl Judge for Stub {
    fn log_dir(&self) -> Option<PathBuf> {
        self.logs.lock().unwrap().clone()
    }
    fn base_red(&self) -> Result<bool, String> {
        Ok(*self.red.lock().unwrap())
    }
    fn ci(&self, _sha: &str) -> Result<Ci, String> {
        if let Some(f) = self.on_ci.lock().unwrap().as_ref() {
            f();
        }
        Ok(self.ci.lock().unwrap().clone())
    }
    fn ci_reading(&self, sha: &str) -> Result<CiReading, String> {
        *self.reads.lock().unwrap() += 1;
        if let Some(r) = self.readings.lock().unwrap().pop_front() {
            return Ok(r);
        }
        self.ci(sha).map(CiReading::plain)
    }
    fn secret_missing(&self, _t: &Train) -> Result<Option<String>, String> {
        Ok(self.secret.lock().unwrap().clone())
    }
}

/// A host that notes how many drafts existed when the tag went out.
struct Spy {
    inner: GitHost,
    fake: Arc<FakeRelease>,
    log: Arc<Mutex<Vec<String>>>,
    /// The fake clock of the wait for a runner; each tick of a pause adds a minute.
    clock: Arc<AtomicU64>,
}

impl Host for Spy {
    fn base_red(&self) -> Result<bool, String> {
        self.inner.base_red()
    }
    fn local_sha(&self) -> Result<String, String> {
        self.inner.local_sha()
    }
    fn remote_sha(&self) -> Result<Option<String>, String> {
        self.inner.remote_sha()
    }
    fn ci(&self, sha: &str) -> Result<Ci, String> {
        self.inner.ci(sha)
    }
    fn ci_reading(&self, sha: &str) -> Result<CiReading, String> {
        self.inner.ci_reading(sha)
    }
    fn ci_pause(&self, _cancelled: &dyn Fn() -> bool) {}
    fn on_remote_base(&self, sha: &str) -> Result<bool, String> {
        self.inner.on_remote_base(sha)
    }
    fn bump_pinned(
        &self,
        t: &Train,
        v: &str,
        b: u64,
        tag: &str,
        sha: &str,
    ) -> Result<Option<String>, String> {
        self.inner.bump_pinned(t, v, b, tag, sha)
    }
    fn workflow_files(&self, sha: &str) -> Vec<(String, String)> {
        self.inner.workflow_files(sha)
    }
    fn registration_file(&self) -> String {
        "projects/scratch.toml".into()
    }
    fn log_path(&self, train: &str, build: u64) -> Option<String> {
        self.inner.log_path(train, build)
    }
    fn now_ms(&self) -> u64 {
        self.clock.load(Ordering::SeqCst)
    }
    fn rest(&self, _tick: Duration) {
        self.clock.fetch_add(MINUTE, Ordering::SeqCst);
    }
    fn secret_missing(&self, t: &Train) -> Result<Option<String>, String> {
        self.inner.secret_missing(t)
    }
    fn plan(&self, t: &Train, w: &World) -> Result<Plan, String> {
        self.inner.plan(t, w)
    }
    fn bump_branch(&self, t: &Train) -> Option<String> {
        self.inner.bump_branch(t)
    }
    fn bump(
        &self,
        t: &Train,
        v: &str,
        b: u64,
        tag: &str,
        base: &str,
    ) -> Result<Option<String>, String> {
        self.inner.bump(t, v, b, tag, base)
    }
    fn revert_bump(&self, c: &str) -> Result<(), String> {
        self.inner.revert_bump(c)
    }
    fn push_tag(&self, tag: &str, sha: &str) -> Result<(), String> {
        self.log.lock().unwrap().push(format!(
            "push_tag after {} create_draft call(s)",
            self.fake.create_calls()
        ));
        self.inner.push_tag(tag, sha)
    }
    fn tag_out(&self, tag: &str) -> Result<bool, String> {
        self.inner.tag_out(tag)
    }
    fn delete_tag(&self, tag: &str) -> Result<(), String> {
        self.inner.delete_tag(tag)
    }
}

pub(crate) struct Rig {
    pub(crate) root: PathBuf,
    pub(crate) origin: PathBuf,
    pub(crate) repo: PathBuf,
    pub(crate) other: PathBuf,
    pub(crate) store: Arc<Store>,
    pub(crate) stub: Arc<Stub>,
    pub(crate) fake: Arc<FakeRelease>,
    pub(crate) spy_log: Arc<Mutex<Vec<String>>>,
    pub(crate) clock: Arc<AtomicU64>,
    pub(crate) runner: Runner,
    pub(crate) train: Train,
    pub(crate) _tmp: Option<tempfile::TempDir>,
}

fn build_runner(
    root: &Path,
    store: &Arc<Store>,
    stub: &Arc<Stub>,
    fake: &Arc<FakeRelease>,
    hook: Arc<dyn Fn(&str) + Send + Sync>,
    wait: Duration,
    clock: &Arc<AtomicU64>,
) -> (Runner, Arc<Mutex<Vec<String>>>) {
    let log = Arc::new(Mutex::new(vec![]));
    let inner = GitHost {
        project: PROJECT,
        repo: mason_daemon::releases::version::Repo {
            path: root.join("repo"),
            base: "main".into(),
            remote: Some("origin".into()),
        },
        judge: stub.clone(),
        annotated: false,
        now_ms: now,
        pause: Duration::from_millis(5),
    };
    let host = Spy {
        inner,
        fake: fake.clone(),
        log: log.clone(),
        clock: clock.clone(),
    };
    let provider: Arc<dyn ReleaseProvider> = fake.clone();
    (
        Runner {
            ledger: Arc::new(StoreLedger(store.clone())),
            host: Arc::new(host),
            provider,
            locks: Arc::new(Locks::default()),
            poll: Duration::from_millis(5),
            wait,
            hook,
            local: None,
        },
        log,
    )
}

fn stub() -> Arc<Stub> {
    Arc::new(Stub {
        red: Mutex::new(false),
        ci: Mutex::new(Ci::Green),
        secret: Mutex::new(None),
        logs: Mutex::default(),
        on_ci: Mutex::new(None),
        readings: Mutex::default(),
        reads: Mutex::new(0),
    })
}

fn train() -> Train {
    mason_releases::parse(TRAIN).unwrap().trains.remove(0)
}

impl Rig {
    /// A fresh scratch world.
    pub(crate) fn new() -> Rig {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().to_path_buf();
        let origin = root.join("origin.git");
        let repo = root.join("repo");
        gi(&root, &["init", "-q", "--bare", "-b", "main", "origin.git"]);
        gi(&root, &["init", "-q", "-b", "main", "repo"]);
        std::fs::write(repo.join("VERSION"), "0.1.0\n").unwrap();
        std::fs::write(repo.join("BUILD"), "0\n").unwrap();
        std::fs::create_dir_all(repo.join(".mason")).unwrap();
        std::fs::write(repo.join(".mason/release.toml"), TRAIN).unwrap();
        gi(&repo, &["add", "."]);
        gi(&repo, &["commit", "-q", "-m", "start"]);
        gi(
            &repo,
            &["remote", "add", "origin", origin.to_str().unwrap()],
        );
        gi(&repo, &["push", "-q", "-u", "origin", "main"]);
        gi(&root, &["clone", "-q", origin.to_str().unwrap(), "other"]);
        let store = Arc::new(Store::open(root.join("events.db")).unwrap());
        store
            .append(Event {
                at: Timestamp(now()),
                kind: EventKind::ProjectRegistered {
                    project: PROJECT,
                    name: "scratch".into(),
                },
            })
            .unwrap();
        let mut r = Rig::at(&root, store, Arc::new(|_: &str| {}), Duration::from_secs(5));
        r._tmp = Some(tmp);
        r
    }

    /// The rig over an existing scratch world (after a restart, or in the child process).
    pub(crate) fn at(
        root: &Path,
        store: Arc<Store>,
        hook: Arc<dyn Fn(&str) + Send + Sync>,
        wait: Duration,
    ) -> Rig {
        let stub = stub();
        *stub.logs.lock().unwrap() = Some(root.join("logs"));
        let fake = Arc::new(FakeRelease::new());
        let clock = Arc::new(AtomicU64::new(START));
        let (runner, spy_log) = build_runner(root, &store, &stub, &fake, hook, wait, &clock);
        Rig {
            root: root.to_path_buf(),
            origin: root.join("origin.git"),
            repo: root.join("repo"),
            other: root.join("other"),
            store,
            stub,
            fake,
            spy_log,
            clock,
            runner,
            train: train(),
            _tmp: None,
        }
    }

    pub(crate) fn job(&self) -> Job {
        Job {
            project: PROJECT,
            train: self.train.clone(),
            trigger: "test".into(),
            version: Some("3.0.4".into()),
            ci_override: None,
            pinned: None,
        }
    }

    pub(crate) fn records(&self) -> Vec<BuildRecord> {
        let mut v: Vec<_> = self
            .store
            .world()
            .unwrap()
            .releases
            .values()
            .cloned()
            .collect();
        v.sort_by_key(|r| r.build);
        v
    }

    fn tags(&self) -> Vec<String> {
        gi(&self.origin, &["tag", "--list"])
            .lines()
            .map(String::from)
            .collect()
    }

    fn local_tags(&self) -> Vec<String> {
        gi(&self.repo, &["tag", "--list"])
            .lines()
            .map(String::from)
            .collect()
    }

    fn on_origin(&self, path: &str) -> String {
        gi(&self.origin, &["show", &format!("main:{path}")])
            .trim()
            .to_string()
    }

    /// A file on the origin's base, byte for byte (`on_origin` trims).
    fn raw_on_origin(&self, path: &str) -> Vec<u8> {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(&self.origin)
            .args(["cat-file", "-p", &format!("main:{path}")])
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        out.stdout
    }

    /// Replace `VERSION` with `bytes` on the base, on the origin too.
    fn set_version_file(&self, bytes: &[u8]) {
        std::fs::write(self.repo.join("VERSION"), bytes).unwrap();
        gi(&self.repo, &["commit", "-q", "-a", "-m", "odd VERSION"]);
        gi(&self.repo, &["push", "-q", "origin", "main"]);
    }

    /// A landing: another clone pushes a commit to the origin's base.
    fn land_elsewhere(&self) {
        land_from(&self.other);
    }

    fn step_state(r: &BuildRecord, step: &str) -> Option<ReleaseStepState> {
        r.steps.iter().find(|s| s.name == step).map(|s| s.state)
    }
}

fn land_from(other: &Path) {
    std::fs::write(other.join("landed.txt"), "x\n").unwrap();
    gi(other, &["add", "."]);
    gi(other, &["commit", "-q", "-m", "a landing"]);
    gi(other, &["push", "-q", "origin", "main"]);
}

fn expect_before_upload(rig: &Rig, fin: &Finished, step: &str, needle: &str) {
    assert_eq!(fin.outcome, ReleaseOutcome::FailedBeforeUpload, "{fin:?}");
    let r = rig.records().pop().unwrap();
    assert_eq!(
        Rig::step_state(&r, step),
        Some(ReleaseStepState::Failed),
        "{r:?}"
    );
    let reason = &r.steps.iter().find(|s| s.name == step).unwrap().reason;
    assert!(reason.contains(needle), "{reason}");
    assert!(rig.tags().is_empty(), "{:?}", rig.tags());
    assert!(rig.local_tags().is_empty());
    assert!(rig.fake.drafts_created().is_empty());
}

fn created(build: u64, version: &str) -> EventKind {
    EventKind::ReleaseBuildCreated {
        project: PROJECT,
        train: "scratch".into(),
        build,
        version: version.into(),
        tag: format!("v{version}-{build}"),
        base_sha: "abc".into(),
        trigger: "test".into(),
        previous_build: None,
        last_public: None,
        landed: 0,
        incoming: 0,
        log_path: String::new(),
    }
}

#[test]
fn every_gate_refuses_with_its_own_reason() {
    // base red
    let rig = Rig::new();
    *rig.stub.red.lock().unwrap() = true;
    let fin = rig.runner.start(&rig.job()).unwrap();
    expect_before_upload(&rig, &fin, "gate", "base-red");

    // local base not equal to the remote's
    let rig = Rig::new();
    rig.land_elsewhere();
    let fin = rig.runner.start(&rig.job()).unwrap();
    expect_before_upload(&rig, &fin, "gate", "base-not-remote");

    // a build of the train is running
    let rig = Rig::new();
    rig.runner.ledger.emit(created(1, "3.0.3")).unwrap();
    let fin = rig.runner.start(&rig.job()).unwrap();
    assert_eq!(fin.build, 2, "the number goes up");
    let r = rig.records().pop().unwrap();
    assert_eq!(Rig::step_state(&r, "gate"), Some(ReleaseStepState::Failed));
    assert!(r.steps[1].reason.contains("build-running"), "{r:?}");

    // CI not green
    let rig = Rig::new();
    *rig.stub.ci.lock().unwrap() = Ci::Red;
    let fin = rig.runner.start(&rig.job()).unwrap();
    expect_before_upload(&rig, &fin, "gate", "ci-not-green");

    // secret missing
    let rig = Rig::new();
    *rig.stub.secret.lock().unwrap() =
        Some("secret `X` is missing: see owner-action task #9".into());
    let fin = rig.runner.start(&rig.job()).unwrap();
    expect_before_upload(&rig, &fin, "releasable", "secret-missing");

    // the version does not pass
    let rig = Rig::new();
    let mut job = rig.job();
    job.version = Some("v3".into());
    let fin = rig.runner.start(&job).unwrap();
    expect_before_upload(&rig, &fin, "version", "well-formed");
    assert_eq!(rig.records().len(), 1, "the number is spent");
}

#[test]
fn an_override_builds_on_red_ci_and_logs_why() {
    let rig = Rig::new();
    *rig.stub.ci.lock().unwrap() = Ci::Red;
    rig.fake.script(Scenario::Ready);
    let mut job = rig.job();
    job.ci_override = Some("flaky lint job".into());
    let fin = rig.runner.start(&job).unwrap();
    assert_eq!(fin.outcome, ReleaseOutcome::Ready, "{fin:?}");
    let r = rig.records().pop().unwrap();
    assert!(
        r.notes.contains("owner override") && r.notes.contains("flaky lint job"),
        "{}",
        r.notes
    );
}

#[test]
fn a_retry_keeps_the_ci_reason_the_build_was_started_with() {
    let rig = Rig::new();
    *rig.stub.ci.lock().unwrap() = Ci::Red;
    rig.fake.script(Scenario::FailedBeforeUpload);
    let mut job = rig.job();
    job.ci_override = Some("flaky lint job".into());
    rig.runner.start(&job).unwrap();
    // The record shows the reason, as `mason release show` prints it.
    let first = rig.records().pop().unwrap();
    assert_eq!(first.ci_override, "flaky lint job");

    // A retry that carries the recorded reason passes the gate.
    rig.fake.script(Scenario::Ready);
    let mut again = rig.job();
    again.ci_override = Some(first.ci_override.clone()).filter(|x| !x.is_empty());
    let fin = rig.runner.retry(&again, 1).unwrap();
    assert_eq!(fin.outcome, ReleaseOutcome::Ready, "{fin:?}");
    let second = rig.records().pop().unwrap();
    assert_eq!(
        (second.build, second.ci_override.as_str()),
        (2, "flaky lint job")
    );
}

#[test]
fn a_build_started_without_a_reason_records_none_and_its_retry_is_still_refused() {
    let rig = Rig::new();
    rig.fake.script(Scenario::FailedBeforeUpload);
    rig.runner.start(&rig.job()).unwrap();
    assert_eq!(rig.records()[0].ci_override, "");
    *rig.stub.ci.lock().unwrap() = Ci::Red;
    let fin = rig.runner.retry(&rig.job(), 1).unwrap();
    assert_eq!(fin.outcome, ReleaseOutcome::FailedBeforeUpload, "{fin:?}");
    let r = rig.records().pop().unwrap();
    assert_eq!(Rig::step_state(&r, "gate"), Some(ReleaseStepState::Failed));
    let gate = r.steps.iter().find(|s| s.name == "gate").unwrap();
    assert!(gate.reason.contains("ci-not-green"), "{}", gate.reason);
}

#[test]
fn a_ready_build_bumps_pushes_and_leaves_a_draft_made_before_the_tag() {
    let rig = Rig::new();
    rig.fake.script(Scenario::Ready);
    let fin = rig.runner.start(&rig.job()).unwrap();
    assert_eq!(fin.outcome, ReleaseOutcome::Ready, "{fin:?}");
    assert_eq!((fin.build, fin.tag.as_str()), (1, "v3.0.4-1"));
    assert_eq!(rig.on_origin("VERSION"), "3.0.4");
    assert_eq!(rig.on_origin("BUILD"), "1");
    assert_eq!(rig.tags(), ["v3.0.4-1"]);
    // The tag points at the bump commit, which is the origin's base and the local one.
    let head = gi(&rig.origin, &["rev-parse", "main"]).trim().to_string();
    assert_eq!(
        gi(&rig.origin, &["rev-parse", "v3.0.4-1^{commit}"]).trim(),
        head
    );
    assert_eq!(gi(&rig.repo, &["rev-parse", "main"]).trim(), head);
    // The draft was made once, before the tag was pushed, and is not the latest release.
    assert_eq!(rig.fake.drafts_created(), ["v3.0.4-1"]);
    assert_eq!(
        *rig.spy_log.lock().unwrap(),
        ["push_tag after 1 create_draft call(s)"]
    );
    assert!(!rig.fake.marked_latest());
    let r = rig.records().pop().unwrap();
    for s in mason_releases::release_run::STEPS {
        assert_eq!(Rig::step_state(&r, s), Some(ReleaseStepState::Done), "{s}");
    }
    assert_eq!(r.visibility, ReleaseVisibility::Draft);
}

#[test]
fn a_tag_only_train_skips_the_bump() {
    let rig = Rig::new();
    let mut job = rig.job();
    job.train.branch_model = mason_releases::BranchModel::TagOnly;
    rig.fake.script(Scenario::Ready);
    let fin = rig.runner.start(&job).unwrap();
    assert_eq!(fin.outcome, ReleaseOutcome::Ready, "{fin:?}");
    let r = rig.records().pop().unwrap();
    assert_eq!(Rig::step_state(&r, "bump"), Some(ReleaseStepState::Skipped));
    assert_eq!(rig.on_origin("VERSION"), "0.1.0");
    assert_eq!(rig.tags(), ["v3.0.4-1"]);
}

#[test]
fn create_draft_is_idempotent_and_never_latest() {
    let f = FakeRelease::new();
    let r = ReleaseRef {
        version: "3.0.4".into(),
        build: 7,
        sha: "abc".into(),
        tag: "v3.0.4-7".into(),
    };
    assert!(f.create_draft(&r).unwrap().created);
    assert!(!f.create_draft(&r).unwrap().created);
    assert_eq!(f.drafts_created(), ["v3.0.4-7"]);
    assert_eq!(f.visibility("v3.0.4-7").unwrap(), Visibility::Draft);
    assert!(!f.marked_latest());
}

#[test]
fn a_failure_before_upload_removes_the_tag_the_draft_and_the_bump() {
    let rig = Rig::new();
    rig.fake.script(Scenario::FailedBeforeUpload);
    rig.fake.set_failures(a_failed_compile());
    let token = ["gh", "p_", &"a1".repeat(20)].concat();
    rig.fake.set_job_log(Ok(&format!(
        "compiling\nerror: no such module\ntoken {token}"
    )));
    let fin = rig.runner.start(&rig.job()).unwrap();
    assert_eq!(fin.outcome, ReleaseOutcome::FailedBeforeUpload, "{fin:?}");
    assert_eq!(
        build_reason(&rig),
        "the build run ended Failed: iOS App: failed at step \"Compile\""
    );
    let r = rig.records().pop().unwrap();
    let log = std::fs::read_to_string(&r.log_path).unwrap();
    assert!(log.contains("error: no such module"), "{log}");
    assert!(log.contains("[secret]") && !log.contains(&token), "{log}");
    assert!(
        fin.errors.iter().all(|e| !e.contains("not deleted")),
        "{fin:?}"
    );
    assert!(rig.tags().is_empty() && rig.local_tags().is_empty());
    assert_eq!(rig.fake.deleted(), ["v3.0.4-1"]);
    assert_eq!(
        rig.on_origin("VERSION"),
        "0.1.0",
        "the bump is reverted: {fin:?}"
    );
    assert_eq!(rig.on_origin("BUILD"), "0");
    assert_eq!(
        gi(&rig.repo, &["rev-parse", "main"]),
        gi(&rig.origin, &["rev-parse", "main"])
    );
    let r = rig.records().pop().unwrap();
    assert_eq!(Rig::step_state(&r, "build"), Some(ReleaseStepState::Failed));
}

fn a_failed_compile() -> RunFailures {
    let mut f = failed_jobs(1, &[("iOS App", None)]);
    f.runs[0].failed[0].step = Some("Compile".into());
    f
}

#[test]
fn a_failed_build_whose_log_cannot_be_read_still_names_the_job() {
    let rig = Rig::new();
    rig.fake.script(Scenario::FailedBeforeUpload);
    rig.fake.set_failures(a_failed_compile());
    rig.fake.set_job_log(Err("the forge is down"));
    let fin = rig.runner.start(&rig.job()).unwrap();
    assert_eq!(fin.outcome, ReleaseOutcome::FailedBeforeUpload, "{fin:?}");
    assert_eq!(
        build_reason(&rig),
        "the build run ended Failed: iOS App: failed at step \"Compile\"; \
         the log of iOS App could not be read"
    );
    let r = rig.records().pop().unwrap();
    let log = std::fs::read_to_string(&r.log_path).unwrap();
    assert!(log.contains("the forge is down"), "{log}");
}

/// Task 4334, the shape of djukebox build 0.1.0-19: GitHub lists the runnerless job first.
/// The rig waits for no runner: these tests are about the reason, not about reruns.
fn a_compile_behind_a_missing_runner(rig: &mut Rig, error: &str) {
    rig.train.runner_wait.max_minutes = 0;
    rig.fake.script(Scenario::FailedBeforeUpload);
    let jobs = [("macOS App", Some(NEVER_GOT_A_RUNNER)), ("Store", None)];
    let mut f = failed_jobs(1, &jobs);
    f.runs[0].failed[1].step = Some("Archive".into());
    f.runs[0].failed[1].error = Some(error.into());
    rig.fake.set_failures(f);
}

#[test]
fn the_reason_gives_the_real_failure_and_its_error_before_a_missing_runner() {
    let mut rig = Rig::new();
    let error = "Missing secrets: MAC_APP_PROFILE_BASE64\nand; more";
    a_compile_behind_a_missing_runner(&mut rig, error);
    rig.runner.start(&rig.job()).unwrap();
    assert_eq!(
        build_reason(&rig),
        "the build run ended Failed: Store: failed at step \"Archive\": \
         Missing secrets: [secret] and, more; macOS App: never got a runner"
    );
    let r = rig.records().pop().unwrap();
    assert_eq!(
        mason_daemon::releases::alerts::reason_of(&r),
        "Store failed at step \"Archive\": Missing secrets: [secret] and, more, \
         macOS App never got a runner"
    );
}

#[test]
fn a_secret_in_a_job_error_is_redacted() {
    let mut rig = Rig::new();
    let token = ["gh", "p_", &"a1".repeat(20)].concat();
    let error = format!("bad token {token} {}", "x ".repeat(300));
    a_compile_behind_a_missing_runner(&mut rig, &error);
    rig.runner.start(&rig.job()).unwrap();
    let reason = build_reason(&rig);
    assert!(
        reason.contains("bad token [secret]") && !reason.contains(&token),
        "{reason}"
    );
    assert!(reason.len() < 320, "cut at 200 characters: {reason}");
}

#[test]
fn a_failure_after_upload_keeps_the_tag_the_draft_and_the_bump() {
    let rig = Rig::new();
    rig.fake.script(Scenario::FailedAfterUpload);
    let fin = rig.runner.start(&rig.job()).unwrap();
    assert_eq!(fin.outcome, ReleaseOutcome::FailedAfterUpload, "{fin:?}");
    assert_eq!(rig.tags(), ["v3.0.4-1"]);
    assert!(rig.fake.deleted().is_empty());
    assert_eq!(rig.fake.visibility("v3.0.4-1").unwrap(), Visibility::Draft);
    assert_eq!(rig.on_origin("VERSION"), "3.0.4");
    let r = rig.records().pop().unwrap();
    assert_eq!(
        r.visibility,
        ReleaseVisibility::Failed,
        "the draft is marked failed"
    );
}

#[test]
fn nothing_is_decided_while_the_run_is_in_progress() {
    let rig = Rig::new();
    let (runner, _) = build_runner(
        &rig.root,
        &rig.store,
        &rig.stub,
        &rig.fake,
        Arc::new(|_: &str| {}),
        Duration::from_millis(60),
        &rig.clock,
    );
    rig.fake.script(Scenario::Running);
    let fin = runner.start(&rig.job()).unwrap();
    assert_eq!(fin.outcome, ReleaseOutcome::Unconfirmed, "{fin:?}");
    assert_eq!(rig.tags(), ["v3.0.4-1"], "the tag stays");
    assert!(rig.fake.deleted().is_empty(), "the draft stays");
    assert_eq!(rig.on_origin("VERSION"), "3.0.4", "the bump stays");
}

#[test]
fn a_retry_after_failure_after_upload_reruns_into_the_same_tag_and_draft() {
    let rig = Rig::new();
    rig.fake.script(Scenario::FailedAfterUpload);
    rig.runner.start(&rig.job()).unwrap();
    rig.fake.script_after_rerun(Scenario::Ready);
    let fin = rig.runner.retry(&rig.job(), 1).unwrap();
    assert_eq!(fin.outcome, ReleaseOutcome::Ready, "{fin:?}");
    assert_eq!((fin.build, fin.version.as_str()), (1, "3.0.4"));
    assert_eq!(rig.records().len(), 1, "no new build");
    assert_eq!(rig.fake.reruns(), 1);
    assert_eq!(
        rig.fake.drafts_created(),
        ["v3.0.4-1"],
        "the draft is not made again"
    );
    assert_eq!(rig.tags(), ["v3.0.4-1"]);
    let r = rig.records().pop().unwrap();
    assert_eq!(
        r.visibility,
        ReleaseVisibility::Draft,
        "no longer marked failed"
    );
}

#[test]
fn a_retry_the_provider_cannot_rerun_takes_the_next_build_number() {
    let rig = Rig::new();
    rig.fake.script(Scenario::FailedAfterUpload);
    rig.runner.start(&rig.job()).unwrap();
    rig.fake.refuse_rerun();
    rig.fake.script(Scenario::Ready);
    let fin = rig.runner.retry(&rig.job(), 1).unwrap();
    assert_eq!(fin.outcome, ReleaseOutcome::Ready, "{fin:?}");
    assert_eq!(
        (fin.build, fin.version.as_str(), fin.tag.as_str()),
        (2, "3.0.4", "v3.0.4-2")
    );
    // The first build's tag is where it was: a pushed tag is never moved.
    assert_eq!(rig.tags(), ["v3.0.4-1", "v3.0.4-2"]);
    let recs = rig.records();
    assert_eq!(
        recs[1].trigger,
        "retry: fake cannot rerun build 1: this provider cannot run failed jobs again"
    );
    assert_eq!(recs[0].outcome, Some(ReleaseOutcome::FailedAfterUpload));
    assert_eq!(recs[0].visibility, ReleaseVisibility::Failed);
}

#[test]
fn a_retry_refused_for_a_passing_reason_changes_nothing_and_works_later() {
    let rig = Rig::new();
    rig.fake.script(Scenario::FailedAfterUpload);
    rig.runner.start(&rig.job()).unwrap();
    let before = rig.records();
    let creates = rig.fake.create_calls();
    let limited = ErrorKind::RateLimited {
        retry_after_s: Some(1247),
    };
    for (kind, say) in [
        (limited, "rate limited, try again in 21 min"),
        (ErrorKind::Unavailable, "unavailable (no answer)"),
        (ErrorKind::Auth, "not authorised (no answer)"),
    ] {
        rig.fake.fail_next_rerun(kind, "no answer");
        let e = rig.runner.retry(&rig.job(), 1).unwrap_err();
        let RunError::Refused(why) = e else {
            panic!("{e:?}")
        };
        assert!(why.starts_with("fake refused the rerun: "), "{why}");
        assert!(why.contains(say), "{why}");
        assert_eq!(rig.records(), before, "nothing was recorded");
    }
    assert_eq!(rig.tags(), ["v3.0.4-1"]);
    assert_eq!(rig.fake.create_calls(), creates, "no draft");
    // The provider answers again: the same build, tag and draft.
    rig.fake.script_after_rerun(Scenario::Ready);
    let fin = rig.runner.retry(&rig.job(), 1).unwrap();
    assert_eq!(fin.outcome, ReleaseOutcome::Ready, "{fin:?}");
    assert_eq!((fin.build, fin.tag.as_str()), (1, "v3.0.4-1"));
    assert_eq!((rig.records().len(), rig.fake.reruns()), (1, 1));
}

#[test]
fn a_retry_after_failure_before_upload_is_a_new_build_of_the_same_version() {
    let rig = Rig::new();
    rig.fake.script(Scenario::FailedBeforeUpload);
    rig.runner.start(&rig.job()).unwrap();
    assert!(rig.tags().is_empty());
    rig.fake.script(Scenario::Ready);
    let fin = rig.runner.retry(&rig.job(), 1).unwrap();
    assert_eq!(fin.outcome, ReleaseOutcome::Ready, "{fin:?}");
    assert_eq!((fin.build, fin.version.as_str()), (2, "3.0.4"));
    assert_eq!(rig.tags(), ["v3.0.4-2"]);
    assert_eq!(rig.on_origin("BUILD"), "2");
    // A ready build is not retried.
    assert!(matches!(
        rig.runner.retry(&rig.job(), 2),
        Err(RunError::Refused(_))
    ));
}

#[test]
fn trains_that_bump_one_branch_share_a_lock() {
    let rig = Rig::new();
    let key = mason_releases::release_run::lock_key(1, Some("main"), "other-train");
    let _held = rig.runner.locks.try_lock(&key).unwrap();
    assert!(matches!(
        rig.runner.start(&rig.job()),
        Err(RunError::Busy(_))
    ));
    assert!(rig.records().is_empty(), "a refused start records nothing");
}

/// A build that got as far as its tag, as an earlier daemon left it in the event log.
fn left_after_push(rig: &Rig) {
    let t = &rig.train;
    let base = rig.runner.host.local_sha().unwrap();
    let w = rig.store.world().unwrap();
    let plan = rig.runner.host.plan(t, &w).unwrap();
    assert_eq!(plan.next_build, 1);
    let emit = |k| rig.runner.ledger.emit(k).unwrap();
    let mut first = created(1, "3.0.4");
    if let EventKind::ReleaseBuildCreated { base_sha, .. } = &mut first {
        *base_sha = base.clone();
    }
    emit(first);
    let step = |name: &str, done: bool| {
        emit(EventKind::ReleaseStepStarted {
            project: PROJECT,
            train: "scratch".into(),
            build: 1,
            step: name.into(),
        });
        if done {
            emit(EventKind::ReleaseStepDone {
                project: PROJECT,
                train: "scratch".into(),
                build: 1,
                step: name.into(),
            });
        }
    };
    for s in ["releasable", "gate", "version", "bump"] {
        step(s, true);
    }
    // The bump landed and the tag is out; the daemon died before it wrote the push.
    let bump = rig
        .runner
        .host
        .bump(t, "3.0.4", 1, "v3.0.4-1", &base)
        .unwrap()
        .expect("a bump commit");
    emit(EventKind::ReleaseProviderRunAttached {
        project: PROJECT,
        train: "scratch".into(),
        build: 1,
        step: "bump".into(),
        provider: "git".into(),
        run_id: bump.clone(),
        url: String::new(),
    });
    step("push", false);
    rig.fake
        .create_draft(&ReleaseRef {
            version: "3.0.4".into(),
            build: 1,
            sha: bump.clone(),
            tag: "v3.0.4-1".into(),
        })
        .unwrap();
    rig.runner.host.push_tag("v3.0.4-1", &bump).unwrap();
}

fn resume_job(t: &Train) -> impl Fn(&BuildRecord) -> Option<Job> + '_ {
    move |r: &BuildRecord| {
        Some(Job {
            project: r.project,
            train: t.clone(),
            trigger: "resume".into(),
            version: None,
            ci_override: None,
            pinned: None,
        })
    }
}

#[test]
fn a_restart_resumes_from_the_replayed_log_without_a_second_build() {
    let rig = Rig::new();
    left_after_push(&rig);
    // The daemon restarts: the store is opened again and the world replayed from its log.
    let path = rig.store.path().to_path_buf();
    let root = rig.root.clone();
    let keep = rig._tmp;
    drop(rig.runner);
    drop(rig.store);
    let store = Arc::new(Store::open(&path).unwrap());
    let again = Rig::at(&root, store, Arc::new(|_: &str| {}), Duration::from_secs(5));
    again.fake.script(Scenario::Ready);
    let t = again.train.clone();
    let out = again.runner.resume(PROJECT, &resume_job(&t));
    assert_eq!(out.len(), 1);
    let fin = out.into_iter().next().unwrap().unwrap();
    assert_eq!(fin.outcome, ReleaseOutcome::Ready, "{fin:?}");
    assert_eq!(again.records().len(), 1, "no second build started");
    assert_eq!(again.tags(), ["v3.0.4-1"]);
    assert_eq!(
        again.on_origin("VERSION"),
        "3.0.4",
        "the bump is not made twice"
    );
    assert_eq!(again.fake.runs_started(), 1);
    drop(keep);
}

// ---- the exit tests (scripts/exit/s1801.sh) ----

#[test]
fn exit_gate() {
    let rig = Rig::new();
    *rig.stub.ci.lock().unwrap() = Ci::Unknown;
    let fin = rig.runner.start(&rig.job()).unwrap();
    expect_before_upload(&rig, &fin, "gate", "ci-not-green");
    assert_eq!(rig.on_origin("VERSION"), "0.1.0");
}

#[test]
fn exit_bump_race_with_a_landing() {
    let rig = Rig::new();
    // The landing arrives after the gate has looked at the base and before the bump.
    let other = rig.other.clone();
    *rig.stub.on_ci.lock().unwrap() = Some(Box::new(move || land_from(&other)));
    let fin = rig.runner.start(&rig.job()).unwrap();
    expect_before_upload(&rig, &fin, "bump", "landing got there first");
    assert_eq!(
        rig.on_origin("VERSION"),
        "0.1.0",
        "the landing wins, nothing is overwritten"
    );
    assert_eq!(rig.on_origin("landed.txt"), "x");
    assert_eq!(
        gi(&rig.origin, &["log", "--format=%s", "main"])
            .lines()
            .next(),
        Some("a landing")
    );
}

#[test]
fn exit_red_before_upload() {
    let rig = Rig::new();
    rig.fake.script(Scenario::FailedBeforeUpload);
    let fin = rig.runner.start(&rig.job()).unwrap();
    assert_eq!(fin.outcome, ReleaseOutcome::FailedBeforeUpload);
    assert!(rig.tags().is_empty() && rig.local_tags().is_empty());
    assert_eq!(rig.fake.deleted(), ["v3.0.4-1"]);
    assert_eq!(
        rig.fake.visibility("v3.0.4-1").unwrap(),
        Visibility::Missing
    );
    assert_eq!(rig.on_origin("VERSION"), "0.1.0");
}

#[test]
fn exit_red_after_upload() {
    let rig = Rig::new();
    rig.fake.script(Scenario::FailedAfterUpload);
    let fin = rig.runner.start(&rig.job()).unwrap();
    assert_eq!(fin.outcome, ReleaseOutcome::FailedAfterUpload);
    assert_eq!(rig.tags(), ["v3.0.4-1"]);
    assert_eq!(rig.fake.visibility("v3.0.4-1").unwrap(), Visibility::Draft);
    assert_eq!(rig.on_origin("VERSION"), "3.0.4");
}

/// The child of `exit_kill_mid_build`: it runs a build whose provider never ends, and says
/// when it is polling. It never returns on its own; the parent kills it. Run by itself, with
/// no `MASON_RELEASE_CHILD`, it does nothing.
#[test]
fn child_build() {
    let Ok(dir) = std::env::var("MASON_RELEASE_CHILD") else {
        return;
    };
    let root = PathBuf::from(dir);
    let marker = root.join("polling");
    let store = Arc::new(Store::open(root.join("events.db")).unwrap());
    let hook: Arc<dyn Fn(&str) + Send + Sync> = Arc::new(move |p: &str| {
        if p == "polling" {
            let _ = std::fs::write(&marker, "x");
        }
    });
    let rig = Rig::at(&root, store, hook, Duration::from_secs(600));
    rig.fake.script(Scenario::Running);
    let _ = rig.runner.start(&rig.job());
}

#[test]
fn exit_kill_mid_build() {
    let rig = Rig::new();
    let root = rig.root.clone();
    let path = rig.store.path().to_path_buf();
    let keep = rig._tmp;
    // Only the child writes from here on.
    drop(rig.runner);
    drop(rig.store);
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "release_runner::child_build",
            "--nocapture",
            "--test-threads=1",
        ])
        .env("MASON_RELEASE_CHILD", &root)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let marker = root.join("polling");
    // A hang guard, not a speed check: the child has a generous two minutes to get there.
    for _ in 0..2400 {
        if marker.exists() {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(marker.exists(), "the child never reached the build");
    // kill -9: no cleanup of any kind runs.
    let _ = std::process::Command::new("kill")
        .args(["-9", &child.id().to_string()])
        .status();
    let _ = child.wait();

    // The daemon comes back: the log is replayed and the same build is picked up.
    let store = Arc::new(Store::open(&path).unwrap());
    let again = Rig::at(&root, store, Arc::new(|_: &str| {}), Duration::from_secs(5));
    let recs = again.records();
    assert_eq!(recs.len(), 1);
    assert_eq!(recs[0].outcome, None, "the killed build has no outcome yet");
    assert_eq!(
        Rig::step_state(&recs[0], "build"),
        Some(ReleaseStepState::Started)
    );
    assert_eq!(again.tags(), ["v3.0.4-1"]);
    // The forge still has the draft and the run the tag fired (the new fake stands in).
    let sha = recs[0]
        .runs
        .iter()
        .find(|r| r.step == "bump")
        .unwrap()
        .run_id
        .clone();
    let rel = ReleaseRef {
        version: "3.0.4".into(),
        build: 1,
        sha,
        tag: "v3.0.4-1".into(),
    };
    again.fake.create_draft(&rel).unwrap();
    again.fake.start(&rel).unwrap();
    again.fake.script(Scenario::Ready);
    let t = again.train.clone();
    let out = again.runner.resume(PROJECT, &resume_job(&t));
    let fin = out.into_iter().next().unwrap().unwrap();
    assert_eq!(fin.outcome, ReleaseOutcome::Ready, "{fin:?}");
    assert_eq!(again.records().len(), 1, "no second build");
    assert_eq!(again.tags(), ["v3.0.4-1"]);
    assert_eq!(again.on_origin("VERSION"), "3.0.4");
    assert_eq!(again.on_origin("BUILD"), "1");
    drop(keep);
}

#[test]
fn files_already_at_the_values_bump_nothing_and_tag_the_base() {
    // A train with no build file, like MASON's own: only the version file can hold values.
    let mut rig = Rig::new();
    rig.train.build.source = mason_releases::BuildSource::Files(vec![]);
    std::fs::write(rig.repo.join("VERSION"), "3.0.4\n").unwrap();
    gi(&rig.repo, &["commit", "-q", "-am", "already there"]);
    gi(&rig.repo, &["push", "-q", "origin", "main"]);
    let base = gi(&rig.origin, &["rev-parse", "main"]).trim().to_string();
    // The host alone: nothing to commit, the base stays.
    let host = GitHost {
        project: PROJECT,
        repo: mason_daemon::releases::version::Repo {
            path: rig.repo.clone(),
            base: "main".into(),
            remote: Some("origin".into()),
        },
        judge: rig.stub.clone(),
        annotated: false,
        now_ms: now,
        pause: Duration::from_millis(5),
    };
    let got = host
        .bump(&rig.train, "3.0.4", 1, "v3.0.4-1", &base)
        .unwrap();
    assert_eq!(got, None);
    assert_eq!(gi(&rig.origin, &["rev-parse", "main"]).trim(), base);
    assert_eq!(gi(&rig.repo, &["rev-parse", "main"]).trim(), base);
    // The whole build: tagged on the base, with no bump run.
    rig.fake.script(Scenario::Ready);
    let fin = rig.runner.start(&rig.job()).unwrap();
    assert_eq!(fin.outcome, ReleaseOutcome::Ready, "{fin:?}");
    assert_eq!(rig.tags(), ["v3.0.4-1"]);
    assert_eq!(
        gi(&rig.origin, &["rev-parse", "v3.0.4-1^{commit}"]).trim(),
        base
    );
    assert_eq!(gi(&rig.origin, &["rev-parse", "main"]).trim(), base);
    let r = rig.records().pop().unwrap();
    assert!(r.runs.iter().all(|x| x.step != "bump"), "{r:?}");
}

// ---- task 3060: the gate waits for pending CI ----

fn going() -> CiReading {
    CiReading {
        pending: true,
        ..CiReading::plain(Ci::Unknown).with_why("still running (CI)")
    }
}

fn no_runs() -> CiReading {
    CiReading::plain(Ci::Unknown).with_why("no CI runs on it")
}

/// Records the text of every note the runner emits.
struct Rec(Arc<dyn Ledger>, Arc<Mutex<Vec<String>>>);

impl Ledger for Rec {
    fn emit(&self, kind: EventKind) -> Result<(), String> {
        if let EventKind::ReleaseNotesDrafted { text, .. } = &kind {
            self.1.lock().unwrap().push(text.clone());
        }
        self.0.emit(kind)
    }
    fn world(&self) -> Result<Arc<World>, String> {
        self.0.world()
    }
}

/// The rig's runner with its notes recorded.
fn recording(rig: &mut Rig) -> Arc<Mutex<Vec<String>>> {
    let texts = Arc::new(Mutex::new(vec![]));
    rig.runner.ledger = Arc::new(Rec(rig.runner.ledger.clone(), texts.clone()));
    texts
}

fn script(rig: &Rig, rs: Vec<CiReading>) {
    rig.stub.readings.lock().unwrap().extend(rs);
}

#[test]
fn pending_ci_is_waited_for_then_the_build_goes_on() {
    let mut rig = Rig::new();
    let texts = recording(&mut rig);
    script(&rig, vec![going(), going()]);
    rig.fake.script(Scenario::Ready);
    let fin = rig.runner.start(&rig.job()).unwrap();
    assert_eq!(fin.outcome, ReleaseOutcome::Ready, "{fin:?}");
    assert_eq!(*rig.stub.reads.lock().unwrap(), 3);
    let t = texts.lock().unwrap().clone();
    assert_eq!(
        t.iter().filter(|l| l.starts_with("waiting for CI")).count(),
        1,
        "{t:?}"
    );
    assert_eq!(
        t.iter()
            .filter(|l| l.starts_with("stopped waiting for CI after 2 min"))
            .count(),
        1,
        "{t:?}"
    );
}

#[test]
fn pending_past_the_bound_fails_and_names_it() {
    let mut rig = Rig::new();
    rig.train.ci_wait.max_minutes = 3;
    script(&rig, (0..10).map(|_| going()).collect());
    let fin = rig.runner.start(&rig.job()).unwrap();
    expect_before_upload(&rig, &fin, "gate", "ci-not-green");
    let r = rig.records().pop().unwrap();
    let reason = &r.steps.iter().find(|s| s.name == "gate").unwrap().reason;
    assert!(reason.contains("still waiting after 3 min"), "{reason}");
    assert_eq!(*rig.stub.reads.lock().unwrap(), 4);
}

#[test]
fn pending_then_red_ends_the_wait_at_once() {
    let rig = Rig::new();
    script(
        &rig,
        vec![
            going(),
            CiReading::plain(Ci::Red).with_why("failed (CI)"),
            going(),
        ],
    );
    let fin = rig.runner.start(&rig.job()).unwrap();
    expect_before_upload(&rig, &fin, "gate", "ci-not-green");
    assert_eq!(*rig.stub.reads.lock().unwrap(), 2);
}

#[test]
fn no_runs_yet_then_runs_appear() {
    let rig = Rig::new();
    script(&rig, vec![no_runs(), going()]);
    rig.fake.script(Scenario::Ready);
    let fin = rig.runner.start(&rig.job()).unwrap();
    assert_eq!(fin.outcome, ReleaseOutcome::Ready, "{fin:?}");
    assert_eq!(*rig.stub.reads.lock().unwrap(), 3);
}

#[test]
fn no_runs_for_good_gives_up_after_a_few_looks() {
    let rig = Rig::new();
    script(&rig, (0..50).map(|_| no_runs()).collect());
    let fin = rig.runner.start(&rig.job()).unwrap();
    expect_before_upload(&rig, &fin, "gate", "ci-not-green");
    assert_eq!(*rig.stub.reads.lock().unwrap(), 7);
}

const DRAFT_LIMITED: mason_adapter_api::service::ErrorKind =
    mason_adapter_api::service::ErrorKind::RateLimited {
        retry_after_s: Some(1247),
    };

#[test]
fn a_rate_limited_draft_is_waited_for_then_the_build_goes_on() {
    let mut rig = Rig::new();
    let texts = recording(&mut rig);
    rig.fake.script(Scenario::Ready);
    rig.fake.fail_next_create(DRAFT_LIMITED);
    rig.fake.fail_next_create(DRAFT_LIMITED);
    let fin = rig.runner.start(&rig.job()).unwrap();
    assert_eq!(fin.outcome, ReleaseOutcome::Ready, "{fin:?}");
    assert_eq!(rig.fake.create_calls(), 3);
    let t = texts.lock().unwrap().clone();
    let waits = t
        .iter()
        .filter(|l| l.starts_with("waiting to create the draft"));
    assert_eq!(waits.count(), 1, "{t:?}");
}

#[test]
fn a_draft_refused_past_the_bound_or_by_an_outage_fails() {
    use mason_adapter_api::service::ErrorKind;
    for (kind, calls) in [(DRAFT_LIMITED, 3), (ErrorKind::Unavailable, 1)] {
        let mut rig = Rig::new();
        rig.train.ci_wait.max_minutes = 2;
        for _ in 0..5 {
            rig.fake.fail_next_create(kind.clone());
        }
        let fin = rig.runner.start(&rig.job()).unwrap();
        expect_before_upload(&rig, &fin, "push", "the draft could not be created");
        assert_eq!(rig.fake.create_calls(), calls);
    }
}

/// The rig's runner asks for the cancel of build 1 when it reaches `point`.
fn cancel_at(rig: &Rig, point: &'static str) -> Runner {
    let locks = rig.runner.locks.clone();
    let mut runner = rig.runner.clone();
    runner.hook = Arc::new(move |p: &str| {
        if p == point {
            locks.ask_cancel(&build_key(PROJECT, "scratch", 1));
        }
    });
    runner
}

/// Cancelled with nothing tagged, drafted or left bumped.
fn expect_cancelled_untagged(rig: &Rig, fin: &Finished) {
    assert_eq!(fin.outcome, ReleaseOutcome::Cancelled, "{fin:?}");
    assert!(rig.tags().is_empty(), "{:?}", rig.tags());
    assert!(rig.local_tags().is_empty());
    assert!(rig.fake.drafts_created().is_empty());
    assert_eq!(rig.on_origin("VERSION"), "0.1.0");
}

#[test]
fn an_owner_cancel_ends_the_wait_for_the_draft() {
    let rig = Rig::new();
    rig.fake.fail_next_create(DRAFT_LIMITED);
    let fin = cancel_at(&rig, "step:push").start(&rig.job()).unwrap();
    expect_cancelled_untagged(&rig, &fin);
    assert_eq!(rig.fake.create_calls(), 1);
    let r = rig.records().pop().unwrap();
    assert!(r.runs.iter().any(|x| x.step == "bump"), "{r:?}");
}

#[test]
fn an_owner_cancel_ends_the_gates_wait() {
    let rig = Rig::new();
    script(&rig, (0..10).map(|_| going()).collect());
    let fin = cancel_at(&rig, "gate:waiting").start(&rig.job()).unwrap();
    expect_cancelled_untagged(&rig, &fin);
    assert_eq!(*rig.stub.reads.lock().unwrap(), 1);
    let r = rig.records().pop().unwrap();
    assert!(!r.runs.iter().any(|x| x.step == "bump"), "{r:?}");
    let gate = r.steps.iter().find(|s| s.name == "gate").unwrap();
    assert!(
        gate.reason.contains("while the gate waited for CI"),
        "{}",
        gate.reason
    );
}

#[test]
fn a_cancel_before_the_bump_stops_the_build() {
    let rig = Rig::new();
    script(&rig, vec![going()]);
    let locks = rig.runner.locks.clone();
    *rig.stub.on_ci.lock().unwrap() = Some(Box::new(move || {
        locks.ask_cancel(&build_key(PROJECT, "scratch", 1));
    }));
    let fin = rig.runner.start(&rig.job()).unwrap();
    expect_cancelled_untagged(&rig, &fin);
    assert_eq!(*rig.stub.reads.lock().unwrap(), 2);
    let r = rig.records().pop().unwrap();
    assert!(!r.runs.iter().any(|x| x.step == "bump"), "{r:?}");
}

#[test]
fn a_cancel_on_record_stops_a_resumed_gate() {
    let rig = Rig::new();
    let sha = gi(&rig.repo, &["rev-parse", "main"]).trim().to_string();
    let mut start = created(1, "3.0.4");
    if let EventKind::ReleaseBuildCreated { base_sha, .. } = &mut start {
        *base_sha = sha;
    }
    let step = |step: &str| EventKind::ReleaseStepStarted {
        project: PROJECT,
        train: "scratch".into(),
        build: 1,
        step: step.into(),
    };
    for kind in [start, step("gate"), marker("cancel-asked", "owner")] {
        rig.runner.ledger.emit(kind).unwrap();
    }
    let t = rig.train.clone();
    let out = rig.runner.resume(PROJECT, &resume_job(&t));
    let fin = out.into_iter().next().unwrap().unwrap();
    expect_cancelled_untagged(&rig, &fin);
    assert_eq!(*rig.stub.reads.lock().unwrap(), 0);
}

#[test]
fn the_rerun_record_survives_a_restart() {
    use mason_daemon::releases::ci_read::{load_requested, save_requested};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("release-ci-reruns");
    assert!(load_requested(&path).is_empty());
    let set: std::collections::HashSet<(String, u32)> =
        [("4242".to_string(), 1), ("4242".to_string(), 2)].into();
    save_requested(&path, &set);
    assert_eq!(load_requested(&path), set);
}

#[test]
fn a_bump_keeps_the_trailing_newline_of_the_files_it_rewrites() {
    let rig = Rig::new();
    rig.fake.script(Scenario::Ready);
    let fin = rig.runner.start(&rig.job()).unwrap();
    assert_eq!(fin.outcome, ReleaseOutcome::Ready, "{fin:?}");
    assert_eq!(rig.raw_on_origin("VERSION"), b"3.0.4\n");
    assert_eq!(rig.raw_on_origin("BUILD"), b"1\n");
}

#[test]
fn reverting_a_bump_restores_the_files_byte_for_byte() {
    let rig = Rig::new();
    rig.fake.script(Scenario::FailedBeforeUpload);
    let fin = rig.runner.start(&rig.job()).unwrap();
    assert_eq!(fin.outcome, ReleaseOutcome::FailedBeforeUpload, "{fin:?}");
    assert_eq!(rig.raw_on_origin("VERSION"), b"0.1.0\n");
    assert_eq!(rig.raw_on_origin("BUILD"), b"0\n");
}

#[test]
fn a_file_without_a_trailing_newline_gets_none_from_a_bump_or_its_revert() {
    let rig = Rig::new();
    rig.set_version_file(b"0.1.0");
    rig.fake.script(Scenario::Ready);
    let fin = rig.runner.start(&rig.job()).unwrap();
    assert_eq!(fin.outcome, ReleaseOutcome::Ready, "{fin:?}");
    assert_eq!(rig.raw_on_origin("VERSION"), b"3.0.4");

    let rig = Rig::new();
    rig.set_version_file(b"0.1.0");
    rig.fake.script(Scenario::FailedBeforeUpload);
    rig.runner.start(&rig.job()).unwrap();
    assert_eq!(rig.raw_on_origin("VERSION"), b"0.1.0");
}

#[test]
fn a_file_with_crlf_and_leading_whitespace_changes_only_its_version() {
    let odd: &[u8] = b"\n  \r\n0.1.0\r\n\r\n";
    let rig = Rig::new();
    rig.set_version_file(odd);
    rig.fake.script(Scenario::Ready);
    let fin = rig.runner.start(&rig.job()).unwrap();
    assert_eq!(fin.outcome, ReleaseOutcome::Ready, "{fin:?}");
    assert_eq!(rig.raw_on_origin("VERSION"), b"\n  \r\n3.0.4\r\n\r\n");

    let rig = Rig::new();
    rig.set_version_file(odd);
    rig.fake.script(Scenario::FailedBeforeUpload);
    rig.runner.start(&rig.job()).unwrap();
    assert_eq!(rig.raw_on_origin("VERSION"), odd);
}

#[test]
fn a_rule_file_that_is_not_utf8_fails_the_bump_naming_it() {
    let rig = Rig::new();
    let bad: &[u8] = b"0.1.0\n\xff\xfe\n";
    rig.set_version_file(bad);
    rig.fake.script(Scenario::Ready);
    let fin = rig.runner.start(&rig.job()).unwrap();
    assert_eq!(fin.outcome, ReleaseOutcome::FailedBeforeUpload, "{fin:?}");
    let r = rig.records().pop().unwrap();
    let step = r.steps.iter().find(|s| s.name == "bump").unwrap();
    assert_eq!(step.state, ReleaseStepState::Failed, "{r:?}");
    assert!(
        step.reason.contains("VERSION") && step.reason.contains("not valid UTF-8"),
        "{}",
        step.reason
    );
    assert_eq!(rig.raw_on_origin("VERSION"), bad, "left untouched");
}

// ---- task 3734: jobs that never got a GitHub runner are rerun ----

/// The djukebox run's shape at `attempt`: these jobs failed, each with its reason.
fn failed_jobs(attempt: u32, jobs: &[(&str, Option<&str>)]) -> RunFailures {
    RunFailures {
        runs: vec![AttemptedRun {
            id: "900".into(),
            attempt,
            failed: jobs
                .iter()
                .map(|(name, infra)| FailedJob {
                    name: (*name).into(),
                    infra: infra.map(String::from),
                    fills_draft: *name == "upload",
                    ..FailedJob::default()
                })
                .collect(),
        }],
    }
}

const RUNNERLESS: [(&str, Option<&str>); 2] = [
    ("iOS App", Some(NEVER_GOT_A_RUNNER)),
    ("Server", Some(NEVER_GOT_A_RUNNER)),
];

fn rerun_marks(r: &BuildRecord) -> Vec<&str> {
    r.runs
        .iter()
        .filter(|x| x.step == "auto-rerun")
        .map(|x| x.run_id.as_str())
        .collect()
}

#[test]
fn runnerless_jobs_are_rerun_and_the_build_goes_on_to_ready() {
    let mut rig = Rig::new();
    let texts = recording(&mut rig);
    rig.fake.script(Scenario::FailedAfterUpload);
    rig.fake.set_failures(failed_jobs(1, &RUNNERLESS));
    rig.fake
        .script_attempt(Scenario::Ready, failed_jobs(2, &[]));
    // The old attempt is still shown for a few looks: its end is not taken for the new one.
    rig.fake.lag_reruns(3);
    let fin = rig.runner.start(&rig.job()).unwrap();
    assert_eq!(fin.outcome, ReleaseOutcome::Ready, "{fin:?}");
    assert_eq!(rig.fake.reruns(), 1);
    let r = rig.records().pop().unwrap();
    assert_eq!(rerun_marks(&r), ["900 attempt 2"]);
    let t = texts.lock().unwrap().clone();
    assert!(
        t.iter()
            .any(|l| l == "iOS App, Server never got a runner; rerunning, attempt 2"),
        "{t:?}"
    );
    assert_eq!(rig.records().len(), 1);
}

#[test]
fn a_real_failure_or_a_job_that_ran_is_not_rerun() {
    for other in [None, Some("cancelled")] {
        let rig = Rig::new();
        rig.fake.script(Scenario::FailedAfterUpload);
        rig.fake.set_failures(failed_jobs(
            1,
            &[("iOS App", Some(NEVER_GOT_A_RUNNER)), ("Server", other)],
        ));
        rig.fake.script_attempt(
            Scenario::FailedAfterUpload,
            failed_jobs(2, &[("Server", other)]),
        );
        let fin = rig.runner.start(&rig.job()).unwrap();
        assert_eq!(fin.outcome, ReleaseOutcome::FailedAfterUpload, "{fin:?}");
        assert_eq!(rig.fake.reruns(), 0, "{other:?}");
        // The dropped job is run again alone; the one that ran never is (task 4333).
        let want: &[&str] = if other.is_none() { &["iOS App"] } else { &[] };
        assert_eq!(rig.fake.job_reruns(), want, "{other:?}");
    }
}

// ---- task 4333: dropped jobs beside a real failure are rerun alone ----

const BESIDE: [(&str, Option<&str>); 2] = [("iOS App", Some(NEVER_GOT_A_RUNNER)), ("Server", None)];

#[test]
fn a_runnerless_job_beside_a_real_failure_is_rerun_alone() {
    let rig = Rig::new();
    let dropped = Some(NEVER_GOT_A_RUNNER);
    let real = ("Server", None);
    rig.fake.script(Scenario::FailedAfterUpload);
    rig.fake.set_failures(failed_jobs(
        1,
        &[("iOS App", dropped), ("macOS App", dropped), real],
    ));
    rig.fake.script_attempt(
        Scenario::FailedAfterUpload,
        failed_jobs(2, &[("macOS App", dropped), real]),
    );
    rig.fake
        .script_attempt(Scenario::FailedAfterUpload, failed_jobs(3, &[real]));
    let fin = rig.runner.start(&rig.job()).unwrap();
    assert_eq!(fin.outcome, ReleaseOutcome::FailedAfterUpload, "{fin:?}");
    assert_eq!(rig.fake.job_reruns(), ["iOS App", "macOS App"]);
    assert_eq!(rig.fake.reruns(), 0);
    assert_eq!(
        build_reason(&rig),
        "the build run ended Failed: Server: failed"
    );
    let r = rig.records().pop().unwrap();
    assert_eq!(
        rerun_marks(&r),
        ["900 attempt 2 job iOS App", "900 attempt 3 job macOS App"]
    );
    // The owner's retry reruns what is left failed: the real failure.
    rig.fake
        .script_attempt(Scenario::Ready, failed_jobs(4, &[]));
    let fin = rig.runner.retry(&rig.job(), 1).unwrap();
    assert_eq!(fin.outcome, ReleaseOutcome::Ready, "{fin:?}");
    assert_eq!(rig.fake.reruns(), 1);
}

#[test]
fn beside_a_real_failure_a_job_is_rerun_at_most_twice() {
    let rig = Rig::new();
    fails_through(&rig, Scenario::FailedAfterUpload, &BESIDE, 4);
    let fin = rig.runner.start(&rig.job()).unwrap();
    assert_eq!(fin.outcome, ReleaseOutcome::FailedAfterUpload, "{fin:?}");
    assert_eq!(rig.fake.job_reruns(), ["iOS App", "iOS App"]);
    assert_eq!(rig.fake.reruns(), 0);
}

#[test]
fn a_restart_does_not_ask_for_the_same_job_rerun_twice() {
    let rig = Rig::new();
    left_after_mark(&rig, "900 attempt 2 job iOS App");
    // The forge has not shown attempt 2 yet: the first looks still give attempt 1's end.
    rig.fake.script(Scenario::FailedAfterUpload);
    rig.fake.set_failures(failed_jobs(1, &BESIDE));
    let looks = Arc::new(Mutex::new(0));
    let (seen, fake) = (looks.clone(), rig.fake.clone());
    let (runner, _) = build_runner(
        &rig.root,
        &rig.store,
        &rig.stub,
        &rig.fake,
        Arc::new(move |p: &str| {
            if p == "polling" {
                let mut n = seen.lock().unwrap();
                *n += 1;
                if *n == 4 {
                    fake.script(Scenario::FailedAfterUpload);
                    fake.set_failures(failed_jobs(2, &[("Server", None)]));
                }
            }
        }),
        Duration::from_secs(5),
        &rig.clock,
    );
    let t = rig.train.clone();
    let out = runner.resume(PROJECT, &resume_job(&t));
    let fin = out.into_iter().next().unwrap().unwrap();
    assert_eq!(fin.outcome, ReleaseOutcome::FailedAfterUpload, "{fin:?}");
    assert!(rig.fake.job_reruns().is_empty());
}

// ---- task 3806: the upload job fails because an asset's job never ran ----

const E2E_AND_UPLOAD: [(&str, Option<&str>); 2] = [
    ("macos-tarball-e2e", Some(NEVER_GOT_A_RUNNER)),
    ("upload", None),
];

#[test]
fn a_draft_job_that_failed_for_a_runnerless_job_is_rerun_with_it() {
    let mut rig = Rig::new();
    let texts = recording(&mut rig);
    rig.fake.script(Scenario::FailedAfterUpload);
    rig.fake.set_failures(failed_jobs(1, &E2E_AND_UPLOAD));
    rig.fake
        .script_attempt(Scenario::Ready, failed_jobs(2, &[]));
    let fin = rig.runner.start(&rig.job()).unwrap();
    assert_eq!(fin.outcome, ReleaseOutcome::Ready, "{fin:?}");
    assert_eq!(rig.fake.reruns(), 1);
    let t = texts.lock().unwrap().clone();
    assert!(
        t.iter()
            .any(|l| l == "macos-tarball-e2e never got a runner; rerunning, attempt 2"),
        "{t:?}"
    );
}

#[test]
fn a_draft_job_alone_or_beside_another_failure_is_not_rerun() {
    let runnerless = ("macos-tarball-e2e", Some(NEVER_GOT_A_RUNNER));
    for jobs in [
        vec![("upload", None)],
        vec![runnerless, ("upload", None), ("linux-package", None)],
        vec![runnerless, ("upload", None), ("testflight", None)],
    ] {
        let rig = Rig::new();
        rig.fake.script(Scenario::FailedAfterUpload);
        rig.fake.set_failures(failed_jobs(1, &jobs));
        for attempt in 2..=3 {
            rig.fake
                .script_attempt(Scenario::FailedAfterUpload, failed_jobs(attempt, &jobs));
        }
        let fin = rig.runner.start(&rig.job()).unwrap();
        assert_eq!(fin.outcome, ReleaseOutcome::FailedAfterUpload, "{fin:?}");
        assert_eq!(rig.fake.reruns(), 0, "{jobs:?}");
        // Only the dropped job may be asked for alone (task 4333), never `upload`.
        let asked = rig.fake.job_reruns();
        assert!(asked.iter().all(|j| j == "macos-tarball-e2e"), "{asked:?}");
    }
}

/// Records when, on the fake clock and in minutes from its start, each rerun was asked for.
struct RerunTimes(Arc<dyn Ledger>, Arc<AtomicU64>, Arc<Mutex<Vec<u64>>>);

impl Ledger for RerunTimes {
    fn emit(&self, kind: EventKind) -> Result<(), String> {
        if let EventKind::ReleaseProviderRunAttached { step, .. } = &kind {
            if step == "auto-rerun" {
                let at = (self.1.load(Ordering::SeqCst) - START) / MINUTE;
                self.2.lock().unwrap().push(at);
            }
        }
        self.0.emit(kind)
    }
    fn world(&self) -> Result<Arc<World>, String> {
        self.0.world()
    }
}

fn rerun_times(rig: &mut Rig) -> Arc<Mutex<Vec<u64>>> {
    let times = Arc::new(Mutex::new(vec![]));
    rig.runner.ledger = Arc::new(RerunTimes(
        rig.runner.ledger.clone(),
        rig.clock.clone(),
        times.clone(),
    ));
    times
}

/// Attempt 1 and the attempts after it, up to `last`, end with `jobs` failed.
fn fails_through(rig: &Rig, sc: Scenario, jobs: &[(&str, Option<&str>)], last: u32) {
    rig.fake.script(sc);
    rig.fake.set_failures(failed_jobs(1, jobs));
    for attempt in 2..=last {
        rig.fake.script_attempt(sc, failed_jobs(attempt, jobs));
    }
}

fn build_reason(rig: &Rig) -> String {
    let r = rig.records().pop().unwrap();
    r.steps
        .iter()
        .find(|s| s.name == "build")
        .unwrap_or_else(|| panic!("no build step: {:?}", r.steps))
        .reason
        .clone()
}

fn entries<'a>(r: &'a BuildRecord, step: &str) -> Vec<&'a str> {
    r.runs
        .iter()
        .filter(|x| x.step == step)
        .map(|x| x.run_id.as_str())
        .collect()
}

#[test]
fn a_failing_draft_job_is_rerun_for_the_whole_window() {
    let mut rig = Rig::new();
    rig.train.runner_wait.max_minutes = 20;
    fails_through(&rig, Scenario::FailedBeforeUpload, &E2E_AND_UPLOAD, 4);
    let fin = rig.runner.start(&rig.job()).unwrap();
    assert_eq!(fin.outcome, ReleaseOutcome::FailedBeforeUpload, "{fin:?}");
    assert_eq!(rig.fake.reruns(), 3);
    assert_eq!(
        build_reason(&rig),
        "the build run ended Failed: macos-tarball-e2e never got a runner in 20 min, 4 attempts"
    );
}

#[test]
fn runnerless_on_four_attempts_then_a_success_is_ready() {
    let mut rig = Rig::new();
    let times = rerun_times(&mut rig);
    fails_through(&rig, Scenario::FailedAfterUpload, &RUNNERLESS, 4);
    rig.fake
        .script_attempt(Scenario::Ready, failed_jobs(5, &[]));
    let fin = rig.runner.start(&rig.job()).unwrap();
    assert_eq!(fin.outcome, ReleaseOutcome::Ready, "{fin:?}");
    assert_eq!(rig.fake.reruns(), 4);
    assert_eq!(
        rig.fake.runs_started(),
        5,
        "one run and four reruns of its failed jobs"
    );
    assert_eq!(*times.lock().unwrap(), [0, 5, 15, 35]);
}

#[test]
fn the_pauses_between_reruns_are_5_10_20_30_30_minutes() {
    let mut rig = Rig::new();
    let times = rerun_times(&mut rig);
    fails_through(&rig, Scenario::FailedAfterUpload, &RUNNERLESS, 6);
    rig.fake
        .script_attempt(Scenario::Ready, failed_jobs(7, &[]));
    let fin = rig.runner.start(&rig.job()).unwrap();
    assert_eq!(fin.outcome, ReleaseOutcome::Ready, "{fin:?}");
    assert_eq!(*times.lock().unwrap(), [0, 5, 15, 35, 65, 95]);
}

#[test]
fn runnerless_for_the_whole_window_fails_once_after_it_and_names_the_jobs() {
    let mut rig = Rig::new();
    rig.train.runner_wait.max_minutes = 60;
    let times = rerun_times(&mut rig);
    fails_through(&rig, Scenario::FailedBeforeUpload, &RUNNERLESS, 5);
    let fin = rig.runner.start(&rig.job()).unwrap();
    assert_eq!(fin.outcome, ReleaseOutcome::FailedBeforeUpload, "{fin:?}");
    // The fifth attempt ends at 35; its pause would end at 65, so nothing more is asked.
    assert_eq!(*times.lock().unwrap(), [0, 5, 15, 35]);
    assert_eq!(rig.clock.load(Ordering::SeqCst), START + 60 * MINUTE);
    assert_eq!(
        build_reason(&rig),
        "the build run ended Failed: iOS App, Server never got a runner in 1 h, 5 attempts"
    );
    assert_eq!(rig.records().len(), 1);
    let w = rig.store.world().unwrap();
    assert!(w.tasks.is_empty(), "no fix task");
}

#[test]
fn a_window_of_zero_minutes_reruns_nothing() {
    let mut rig = Rig::new();
    rig.train.runner_wait.max_minutes = 0;
    fails_through(&rig, Scenario::FailedBeforeUpload, &RUNNERLESS, 1);
    let fin = rig.runner.start(&rig.job()).unwrap();
    assert_eq!(fin.outcome, ReleaseOutcome::FailedBeforeUpload, "{fin:?}");
    assert_eq!(rig.fake.reruns(), 0);
    assert!(
        build_reason(&rig).ends_with("never got a runner, on attempt 1"),
        "{}",
        build_reason(&rig)
    );
}

#[test]
fn while_it_waits_the_build_says_for_what_and_until_when() {
    let mut rig = Rig::new();
    fails_through(&rig, Scenario::FailedAfterUpload, &RUNNERLESS, 2);
    rig.fake
        .script_attempt(Scenario::Ready, failed_jobs(3, &[]));
    let seen = Arc::new(Mutex::new(vec![]));
    let (said, store) = (seen.clone(), rig.store.clone());
    rig.runner.hook = Arc::new(move |p: &str| {
        if p == "resting" {
            let w = store.world().unwrap();
            let r = w.releases.values().next().unwrap().clone();
            let shown = mason_daemon::releases::record_json(&w, &r);
            let step = shown["steps"]
                .as_array()
                .unwrap()
                .iter()
                .find(|s| s["name"] == "build")
                .unwrap()
                .clone();
            said.lock().unwrap().push((
                step["reason"].as_str().unwrap().to_string(),
                r.notes.clone(),
                r.finished(),
            ));
        }
    });
    let fin = rig.runner.start(&rig.job()).unwrap();
    assert_eq!(fin.outcome, ReleaseOutcome::Ready, "{fin:?}");
    let (reason, note, finished) = seen.lock().unwrap()[0].clone();
    assert!(
        reason.starts_with("Waiting for a GitHub runner: iOS App, Server (attempt 3, until "),
        "{reason}"
    );
    assert_eq!(note, reason);
    assert!(!finished, "the build stays running");
}

#[test]
fn an_owner_cancel_during_a_pause_ends_the_build() {
    let rig = Rig::new();
    fails_through(&rig, Scenario::FailedAfterUpload, &RUNNERLESS, 3);
    let locks = rig.runner.locks.clone();
    let mut runner = rig.runner.clone();
    runner.hook = Arc::new(move |p: &str| {
        if p == "resting" {
            locks.ask_cancel(&build_key(PROJECT, "scratch", 1));
        }
    });
    let fin = runner.start(&rig.job()).unwrap();
    assert_eq!(fin.outcome, ReleaseOutcome::Cancelled, "{fin:?}");
    assert_eq!(rig.fake.reruns(), 1);
    let after = rig.clock.load(Ordering::SeqCst) - START;
    assert!(after < 5 * MINUTE, "the pause was not sat out: {after}");
}

#[test]
fn an_owner_retry_opens_a_new_window() {
    let mut rig = Rig::new();
    rig.train.runner_wait.max_minutes = 10;
    let times = rerun_times(&mut rig);
    fails_through(&rig, Scenario::FailedAfterUpload, &RUNNERLESS, 3);
    let fin = rig.runner.start(&rig.job()).unwrap();
    assert_eq!(fin.outcome, ReleaseOutcome::FailedAfterUpload, "{fin:?}");
    assert_eq!(rig.fake.reruns(), 2);
    // The owner's rerun is attempt 4; no runner again, then one.
    rig.fake
        .script_attempt(Scenario::FailedAfterUpload, failed_jobs(4, &RUNNERLESS));
    rig.fake
        .script_attempt(Scenario::Ready, failed_jobs(5, &[]));
    let fin = rig.runner.retry(&rig.job(), 1).unwrap();
    assert_eq!(fin.outcome, ReleaseOutcome::Ready, "{fin:?}");
    assert_eq!(*times.lock().unwrap(), [0, 5, 10], "asked at once again");
    let r = rig.records().pop().unwrap();
    assert_eq!(entries(&r, "runner-wait-since").len(), 2);
}

/// A build a daemon left after asking for the rerun of attempt 1.
fn left_after_rerun(rig: &Rig) {
    left_after_mark(rig, "900 attempt 2");
}

/// [`left_after_rerun`] with the rerun's mark given.
fn left_after_mark(rig: &Rig, mark: &str) {
    left_after_push(rig);
    let emit = |k| rig.runner.ledger.emit(k).unwrap();
    let step = |name: &str| (PROJECT, "scratch".to_string(), 1, name.to_string());
    let (project, train, build, s) = step("push");
    emit(EventKind::ReleaseStepDone {
        project,
        train,
        build,
        step: s,
    });
    let (project, train, build, s) = step("build");
    emit(EventKind::ReleaseStepStarted {
        project,
        train,
        build,
        step: s,
    });
    let r = rig.records().pop().unwrap();
    let sha = r.runs.iter().find(|x| x.step == "bump").unwrap();
    let run = rig
        .fake
        .start(&ReleaseRef {
            version: r.version.clone(),
            build: 1,
            sha: sha.run_id.clone(),
            tag: r.tag.clone(),
        })
        .unwrap();
    emit(EventKind::ReleaseProviderRunAttached {
        project: PROJECT,
        train: "scratch".into(),
        build: 1,
        step: "build".into(),
        provider: "fake".into(),
        run_id: run.0,
        url: String::new(),
    });
    emit(marker("runner-wait-since", &START.to_string()));
    emit(marker("auto-rerun", mark));
}

fn marker(step: &str, run_id: &str) -> EventKind {
    EventKind::ReleaseProviderRunAttached {
        project: PROJECT,
        train: "scratch".into(),
        build: 1,
        step: step.into(),
        provider: "fake".into(),
        run_id: run_id.into(),
        url: String::new(),
    }
}

#[test]
fn a_restart_after_a_rerun_request_does_not_ask_again() {
    let rig = Rig::new();
    left_after_rerun(&rig);
    // The forge has not shown attempt 2 yet: the first looks still give attempt 1's end.
    rig.fake.script(Scenario::FailedAfterUpload);
    rig.fake.set_failures(failed_jobs(1, &RUNNERLESS));
    let looks = Arc::new(Mutex::new(0));
    let (seen, fake) = (looks.clone(), rig.fake.clone());
    let (runner, _) = build_runner(
        &rig.root,
        &rig.store,
        &rig.stub,
        &rig.fake,
        Arc::new(move |p: &str| {
            if p == "polling" {
                let mut n = seen.lock().unwrap();
                *n += 1;
                if *n == 4 {
                    fake.script(Scenario::Ready);
                    fake.set_failures(failed_jobs(2, &[]));
                }
            }
        }),
        Duration::from_secs(5),
        &rig.clock,
    );
    let t = rig.train.clone();
    let out = runner.resume(PROJECT, &resume_job(&t));
    let fin = out.into_iter().next().unwrap().unwrap();
    assert_eq!(fin.outcome, ReleaseOutcome::Ready, "{fin:?}");
    assert_eq!(rig.fake.reruns(), 0);
    let r = rig.records().pop().unwrap();
    assert_eq!(entries(&r, "runner-wait-since"), [START.to_string()]);
}

#[test]
fn a_restart_during_a_pause_keeps_the_window_and_the_pause() {
    let mut rig = Rig::new();
    left_after_rerun(&rig);
    // Attempt 2 ended runnerless a minute in; the daemon went down four minutes short of the
    // rerun, and comes back two minutes in.
    rig.runner
        .ledger
        .emit(marker(
            "runner-wait-next",
            &format!("3 {}", START + 6 * MINUTE),
        ))
        .unwrap();
    rig.clock.store(START + 2 * MINUTE, Ordering::SeqCst);
    let times = rerun_times(&mut rig);
    rig.fake.script(Scenario::FailedAfterUpload);
    rig.fake.set_failures(failed_jobs(2, &RUNNERLESS));
    rig.fake
        .script_attempt(Scenario::Ready, failed_jobs(3, &[]));
    let t = rig.train.clone();
    let out = rig.runner.resume(PROJECT, &resume_job(&t));
    let fin = out.into_iter().next().unwrap().unwrap();
    assert_eq!(fin.outcome, ReleaseOutcome::Ready, "{fin:?}");
    assert_eq!(rig.fake.reruns(), 1);
    assert_eq!(*times.lock().unwrap(), [6]);
    let r = rig.records().pop().unwrap();
    assert_eq!(entries(&r, "runner-wait-since"), [START.to_string()]);
}

#[test]
fn an_owner_cancel_is_never_followed_by_a_rerun() {
    let rig = Rig::new();
    rig.fake.script(Scenario::Running);
    rig.fake.set_failures(failed_jobs(1, &RUNNERLESS));
    let (locks, fake) = (rig.runner.locks.clone(), rig.fake.clone());
    let mut runner = rig.runner.clone();
    runner.hook = Arc::new(move |p: &str| {
        if p == "polling" && fake.cancels() == 0 {
            locks.ask_cancel(&build_key(PROJECT, "scratch", 1));
        }
    });
    let fin = runner.start(&rig.job()).unwrap();
    assert_eq!(fin.outcome, ReleaseOutcome::Cancelled, "{fin:?}");
    assert_eq!(rig.fake.reruns(), 0);

    // The cancel is on record, so a restart that lost the flag does not rerun either.
    let rig = Rig::new();
    left_after_push(&rig);
    rig.runner
        .ledger
        .emit(marker("cancel-asked", "owner"))
        .unwrap();
    rig.fake.set_failures(failed_jobs(1, &RUNNERLESS));
    let r = rig.records().pop().unwrap();
    rig.fake
        .start(&ReleaseRef {
            version: r.version.clone(),
            build: 1,
            sha: r
                .runs
                .iter()
                .find(|x| x.step == "bump")
                .unwrap()
                .run_id
                .clone(),
            tag: r.tag.clone(),
        })
        .unwrap();
    rig.fake.script(Scenario::FailedAfterUpload);
    let t = rig.train.clone();
    let out = rig.runner.resume(PROJECT, &resume_job(&t));
    let fin = out.into_iter().next().unwrap().unwrap();
    assert_eq!(fin.outcome, ReleaseOutcome::Cancelled, "{fin:?}");
    assert_eq!(rig.fake.reruns(), 0);
}

/// The rig's base holds `release.yml` with these job names; the fake maps `mapped` to `draft`.
fn mapped_rig(workflow: &str, mapped: &str) -> Rig {
    let rig = Rig::new();
    std::fs::create_dir_all(rig.repo.join(".github/workflows")).unwrap();
    std::fs::write(rig.repo.join(".github/workflows/release.yml"), workflow).unwrap();
    gi(&rig.repo, &["add", "."]);
    gi(&rig.repo, &["commit", "-q", "-m", "workflow"]);
    gi(&rig.repo, &["push", "-q", "origin", "main"]);
    rig.fake.set_mapping(&[(mapped, "draft")]);
    rig.fake.set_jobs(&["Upload installers"]);
    rig.fake.script(Scenario::Ready);
    rig
}

const WORKFLOW: &str =
    "jobs:\n  upload:\n    name: Upload installers\n    steps:\n      - name: Attach\n";

#[test]
fn a_draft_name_no_workflow_has_refuses_before_the_tag() {
    let rig = mapped_rig(WORKFLOW, "Publish Release (draft)");
    let head = gi(&rig.origin, &["rev-parse", "main"]);
    let fin = rig.runner.start(&rig.job()).unwrap();
    expect_before_upload(&rig, &fin, "releasable", "Publish Release (draft)");
    let reason = &fin.errors[0];
    for want in [
        "`[release.steps]`",
        "projects/scratch.toml",
        "Upload installers",
    ] {
        assert!(reason.contains(want), "{reason}");
    }
    assert_eq!(gi(&rig.origin, &["rev-parse", "main"]), head, "no bump");
    assert_eq!(rig.fake.create_calls(), 0);
}

#[test]
fn an_unreadable_workflow_does_not_refuse() {
    let rig = mapped_rig("jobs: {}\n", "Upload installers");
    rig.fake
        .set_mapping(&[("Upload installers", "draft"), ("Gone", "build")]);
    let fin = rig.runner.start(&rig.job()).unwrap();
    assert_eq!(fin.outcome, ReleaseOutcome::Ready, "{fin:?}");
    // Read, the same stale name is told in the notes and refuses nothing.
    let rig = mapped_rig(WORKFLOW, "Upload installers");
    rig.fake
        .set_mapping(&[("Upload installers", "draft"), ("Gone", "build")]);
    let fin = rig.runner.start(&rig.job()).unwrap();
    assert_eq!(fin.outcome, ReleaseOutcome::Ready, "{fin:?}");
    let notes = rig.records().pop().unwrap().notes;
    assert!(notes.contains("\"Gone\""), "{notes}");
}

/// A build whose workflows are green and whose mapping names no job that ran. The workflow is
/// not understood, so the build is not refused before it starts.
fn draft_unseen_rig() -> (Rig, Finished) {
    let rig = mapped_rig("jobs: {}\n", "Publish Release (draft)");
    let fin = rig.runner.start(&rig.job()).unwrap();
    (rig, fin)
}

#[test]
fn a_green_run_without_the_draft_job_says_which_names_matched_nothing() {
    let (rig, fin) = draft_unseen_rig();
    assert_eq!(fin.outcome, ReleaseOutcome::FailedAfterUpload, "{fin:?}");
    let r = rig.records().pop().unwrap();
    assert_eq!(Rig::step_state(&r, "draft"), Some(ReleaseStepState::Failed));
    let reason = &r.steps.iter().find(|s| s.name == "draft").unwrap().reason;
    for want in [
        "\"Publish Release (draft)\"",
        "Upload installers",
        "projects/scratch.toml",
        &format!("mason release retry {}", r.id.0),
    ] {
        assert!(reason.contains(want), "{reason}");
    }
}

#[test]
fn a_retry_after_the_mapping_is_corrected_is_ready_without_a_new_run() {
    let (rig, fin) = draft_unseen_rig();
    assert_eq!(fin.outcome, ReleaseOutcome::FailedAfterUpload, "{fin:?}");
    rig.fake.set_mapping(&[("Upload installers", "draft")]);
    let fin = rig.runner.retry(&rig.job(), 1).unwrap();
    assert_eq!(fin.outcome, ReleaseOutcome::Ready, "{fin:?}");
    assert_eq!((fin.build, rig.records().len()), (1, 1));
    assert_eq!((rig.fake.runs_started(), rig.fake.reruns()), (1, 0));
}

#[test]
fn a_cancel_after_an_unrecorded_tag_push_is_left_to_the_run() {
    let rig = Rig::new();
    let sha = gi(&rig.repo, &["rev-parse", "main"]).trim().to_string();
    let mut start = created(1, "3.0.4");
    let mut tag = String::new();
    if let EventKind::ReleaseBuildCreated {
        base_sha, tag: t, ..
    } = &mut start
    {
        *base_sha = sha.clone();
        tag = t.clone();
    }
    rig.runner.ledger.emit(start).unwrap();
    for (step, done) in [
        ("releasable", true),
        ("gate", true),
        ("version", true),
        ("bump", true),
        ("push", false),
    ] {
        let (project, train, step) = (PROJECT, "scratch".to_string(), step.to_string());
        rig.runner
            .ledger
            .emit(EventKind::ReleaseStepStarted {
                project,
                train: train.clone(),
                build: 1,
                step: step.clone(),
            })
            .unwrap();
        if done {
            rig.runner
                .ledger
                .emit(EventKind::ReleaseStepDone {
                    project,
                    train,
                    build: 1,
                    step,
                })
                .unwrap();
        }
    }
    rig.runner
        .ledger
        .emit(marker("cancel-asked", "owner"))
        .unwrap();
    // The restart came after the tag went out and before it was recorded.
    gi(&rig.repo, &["tag", &tag, &sha]);
    gi(&rig.repo, &["push", "-q", "origin", &tag]);
    rig.fake
        .create_draft(&ReleaseRef {
            version: "3.0.4".into(),
            build: 1,
            sha,
            tag: tag.clone(),
        })
        .unwrap();
    rig.fake.script(Scenario::Ready);
    let t = rig.train.clone();
    let out = rig.runner.resume(PROJECT, &resume_job(&t));
    let fin = out.into_iter().next().unwrap().unwrap();
    assert_eq!(fin.outcome, ReleaseOutcome::Ready, "{fin:?}");
    assert_eq!(rig.tags(), [tag]);
}

// Task 3759: the watchdog over open records. The clock is the `now` each pass is given, the
// provider is the fake, and nothing waits.

const MIN: u64 = 60_000;

/// The watchdog's outside: the fake provider, and a follow that either drives the build on
/// with the rig's runner, as a restart does, or cannot.
struct Watched<'a> {
    rig: &'a Rig,
    follows: std::cell::Cell<u32>,
    drives: bool,
}

impl Probe for Watched<'_> {
    fn provider(&self, _r: &BuildRecord) -> Option<Arc<dyn ReleaseProvider>> {
        Some(self.rig.fake.clone())
    }
    fn follow(&self, r: &BuildRecord) -> Followed {
        self.follows.set(self.follows.get() + 1);
        if !self.drives {
            return Followed::Cannot("no such train".into());
        }
        let job = self.rig.job();
        let _g = self.rig.runner.lock(&job).unwrap();
        self.rig.runner.run_begun(&job, r.build).unwrap();
        Followed::Started
    }
}

fn watched(rig: &Rig, drives: bool) -> Watched<'_> {
    Watched {
        rig,
        follows: Default::default(),
        drives,
    }
}

/// A build an earlier thread left at `build` with a run the provider knows. Returns the time
/// its running counts from: its creation, moved on by what the gate took.
fn abandoned(rig: &Rig) -> u64 {
    let begun = rig.runner.begin(&rig.job()).unwrap();
    let (build, tag) = (begun.build, begun.tag.clone());
    drop(begun);
    let run = rig
        .fake
        .start(&ReleaseRef {
            version: "3.0.4".into(),
            build,
            sha: "abc".into(),
            tag,
        })
        .unwrap();
    for kind in [
        EventKind::ReleaseStepStarted {
            project: PROJECT,
            train: "scratch".into(),
            build,
            step: "build".into(),
        },
        EventKind::ReleaseProviderRunAttached {
            project: PROJECT,
            train: "scratch".into(),
            build,
            step: "build".into(),
            provider: "fake".into(),
            run_id: run.0,
            url: String::new(),
        },
    ] {
        rig.runner.ledger.emit(kind).unwrap();
    }
    let r = rig.records().pop().unwrap();
    let gate = r.steps.iter().find(|s| s.name == "gate").unwrap();
    r.created_at.0 + (gate.ended_at.unwrap().0 - gate.started_at.0)
}

fn look(rig: &Rig, watch: &Watch, probe: &Watched, at: u64) -> Vec<Warning> {
    let w = rig.store.world().unwrap();
    watch.pass(&w, at, probe);
    watch.warnings(&w)
}

#[test]
fn a_build_whose_run_ended_unfollowed_is_followed_again_and_the_outcome_settles_it() {
    let rig = Rig::new();
    let at = abandoned(&rig);
    rig.fake.script(Scenario::FailedBeforeUpload);
    let (watch, probe) = (Watch::default(), watched(&rig, true));
    for later in [0, 5 * MIN] {
        assert_eq!(look(&rig, &watch, &probe, at + later), vec![]);
        assert_eq!(probe.follows.get(), 0, "inside the grace period");
    }
    assert_eq!(look(&rig, &watch, &probe, at + 10 * MIN), vec![]);
    assert_eq!(probe.follows.get(), 1);
    let r = rig.records().pop().unwrap();
    assert_eq!(r.outcome, Some(ReleaseOutcome::FailedBeforeUpload));
}

#[test]
fn a_build_that_cannot_be_followed_is_flagged_lost_until_an_outcome_is_recorded() {
    let rig = Rig::new();
    let at = abandoned(&rig);
    rig.fake.script(Scenario::FailedBeforeUpload);
    let (watch, probe) = (Watch::default(), watched(&rig, false));
    look(&rig, &watch, &probe, at);
    let found = look(&rig, &watch, &probe, at + 10 * MIN);
    assert_eq!(found.len(), 1, "{found:?}");
    let x = &found[0];
    assert!(x.lost);
    assert_eq!(
        x.line,
        "scratch 3.0.4 build 1: MASON lost track of this build; fake says it failed"
    );
    assert_eq!(
        x.detail,
        format!(
            "Run `mason release watch {}`. The run: https://forge.test/runs/1",
            x.id.0
        )
    );
    // The watchdog decided nothing about the build.
    let r = rig.records().pop().unwrap();
    assert_eq!(r.outcome, None);
    assert_eq!(rig.fake.reruns(), 0);
    assert_eq!(rig.fake.cancels(), 0);
    assert!(rig.fake.deleted().is_empty());

    rig.runner
        .ledger
        .emit(EventKind::ReleaseOutcomeRecorded {
            project: PROJECT,
            train: "scratch".into(),
            build: 1,
            outcome: ReleaseOutcome::FailedBeforeUpload,
            errors: vec![],
        })
        .unwrap();
    assert_eq!(look(&rig, &watch, &probe, at + 15 * MIN), vec![]);
}

#[test]
fn a_provider_outage_flags_nothing() {
    let rig = Rig::new();
    let at = abandoned(&rig);
    rig.fake.script(Scenario::FailedBeforeUpload);
    rig.fake.outage(true);
    let (watch, probe) = (Watch::default(), watched(&rig, false));
    for later in [0, 20 * MIN, 600 * MIN] {
        assert_eq!(look(&rig, &watch, &probe, at + later), vec![]);
    }
    assert_eq!(probe.follows.get(), 0);
    // Back again: the grace period starts at the first answer.
    rig.fake.outage(false);
    assert_eq!(look(&rig, &watch, &probe, at + 700 * MIN).len(), 0);
    assert_eq!(look(&rig, &watch, &probe, at + 710 * MIN).len(), 1);
}

#[test]
fn a_build_waiting_at_the_gate_is_not_flagged() {
    let rig = Rig::new();
    rig.runner.ledger.emit(created(1, "3.0.4")).unwrap();
    rig.runner
        .ledger
        .emit(EventKind::ReleaseStepStarted {
            project: PROJECT,
            train: "scratch".into(),
            build: 1,
            step: "gate".into(),
        })
        .unwrap();
    let at = rig.records()[0].created_at.0;
    let (watch, probe) = (Watch::default(), watched(&rig, false));
    assert_eq!(look(&rig, &watch, &probe, at + 600 * MIN), vec![]);
}

#[test]
fn a_build_still_going_past_the_limit_is_flagged_slow() {
    let rig = Rig::new();
    let at = abandoned(&rig);
    rig.fake.script(Scenario::Running);
    let (watch, probe) = (Watch::default(), watched(&rig, false));
    assert_eq!(look(&rig, &watch, &probe, at + 179 * MIN), vec![]);
    let found = look(&rig, &watch, &probe, at + 360 * MIN);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(!found[0].lost);
    assert_eq!(
        found[0].line,
        "scratch 3.0.4 build 1 has been running for 6 h"
    );
    assert_eq!(probe.follows.get(), 0);
}

#[test]
fn the_limit_is_three_times_the_trains_typical_build() {
    let rig = Rig::new();
    let at = abandoned(&rig);
    // Three ready builds of 90 minutes each.
    for build in 2..5 {
        // Later than every event so far: the log's time never goes back.
        let start = at + 1000 * MIN * build;
        let (project, train) = (PROJECT, "scratch".to_string());
        for (t, kind) in [
            (start, created(build, "3.0.3")),
            (
                start,
                EventKind::ReleaseStepStarted {
                    project,
                    train: train.clone(),
                    build,
                    step: "build".into(),
                },
            ),
            (
                start + 90 * MIN,
                EventKind::ReleaseStepDone {
                    project,
                    train: train.clone(),
                    build,
                    step: "build".into(),
                },
            ),
            (
                start + 90 * MIN,
                EventKind::ReleaseOutcomeRecorded {
                    project,
                    train: train.clone(),
                    build,
                    outcome: ReleaseOutcome::Ready,
                    errors: vec![],
                },
            ),
        ] {
            rig.store
                .append(Event {
                    at: Timestamp(t),
                    kind,
                })
                .unwrap();
        }
    }
    rig.fake.script(Scenario::Running);
    let (watch, probe) = (Watch::default(), watched(&rig, false));
    assert_eq!(look(&rig, &watch, &probe, at + 200 * MIN), vec![]);
    let found = look(&rig, &watch, &probe, at + 300 * MIN);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(
        found[0].line,
        "scratch 3.0.4 build 1 has been running for 5 h, usually 1 h 30 min"
    );
}

#[test]
fn a_pinned_build_resumed_after_a_restart_keeps_its_commit() {
    let rig = Rig::new();
    let a = gi(&rig.repo, &["rev-parse", "main"]).trim().to_string();
    rig.land_elsewhere();
    let b = gi(&rig.origin, &["rev-parse", "main"]).trim().to_string();
    // The daemon died right after it recorded the build.
    let mut first = created(1, "3.0.4");
    if let EventKind::ReleaseBuildCreated {
        base_sha, trigger, ..
    } = &mut first
    {
        *base_sha = a.clone();
        *trigger = "after-run".into();
    }
    StoreLedger(rig.store.clone()).emit(first).unwrap();
    rig.fake.script(Scenario::Ready);
    let t = rig.train.clone();
    let out = rig.runner.resume(PROJECT, &resume_job(&t));
    let fin = out.into_iter().next().unwrap().unwrap();
    assert_eq!(fin.outcome, ReleaseOutcome::Ready, "{fin:?}");
    let parent = gi(&rig.origin, &["rev-parse", "v3.0.4-1^"]);
    assert_eq!(parent.trim(), a);
    assert_eq!(gi(&rig.origin, &["rev-parse", "main"]).trim(), b);
}

#[test]
fn a_pinned_build_that_fails_leaves_the_base_alone() {
    let rig = Rig::new();
    let a = gi(&rig.repo, &["rev-parse", "main"]).trim().to_string();
    rig.land_elsewhere();
    let b = gi(&rig.origin, &["rev-parse", "main"]).trim().to_string();
    rig.fake.script(Scenario::FailedBeforeUpload);
    let fin = rig
        .runner
        .start(&Job {
            pinned: Some(a),
            ..rig.job()
        })
        .unwrap();
    assert_eq!(fin.outcome, ReleaseOutcome::FailedBeforeUpload, "{fin:?}");
    assert!(!fin.errors.iter().any(|e| e.contains("revert")), "{fin:?}");
    assert_eq!(gi(&rig.origin, &["rev-parse", "main"]).trim(), b);
    assert!(rig.tags().is_empty());
    assert_eq!(gi(&rig.origin, &["for-each-ref", "refs/mason"]).trim(), "");
}
