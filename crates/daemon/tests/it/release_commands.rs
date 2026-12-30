// SPDX-License-Identifier: GPL-3.0-or-later

//! The owner's commands on the release runner (task 1698, decision 1823): start (default and
//! typed version, empty builds, dry run), cancel, retry, watch, clear-failed and the last
//! attempt, over the real router, a scratch repository with an origin and the fake provider.
//! The `exit_` tests are run by scripts/exit/s2048.sh.

use crate::support::lw::*;
use crate::support::release_fake::{FakeRelease, Scenario};
use crate::support::*;
use mason_adapter_api::service::ErrorKind;
use mason_core::*;
use mason_daemon::releases::commands::Kit;
use mason_daemon::releases::githost::Judge;
use mason_daemon::Daemon;
use mason_releases::release_run::Ci;
use mason_releases::Train;
use serde_json::{json, Value};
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

struct Stub {
    ci: Mutex<Ci>,
}

impl Judge for Stub {
    fn base_red(&self) -> Result<bool, String> {
        Ok(false)
    }
    fn ci(&self, _sha: &str) -> Result<Ci, String> {
        Ok(self.ci.lock().unwrap().clone())
    }
    fn secret_missing(&self, _t: &Train) -> Result<Option<String>, String> {
        Ok(None)
    }
}

struct T {
    w: W,
    fake: Arc<FakeRelease>,
    stub: Arc<Stub>,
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
    // The local base is the origin's (the runner refuses a base that is not the remote's).
    sh(&w.s.repo, &["fetch", "-q", "origin"]);
    sh(&w.s.repo, &["update-ref", "refs/heads/main", "origin/main"]);
    sh(&w.s.repo, &["reset", "-q", "--hard", "HEAD"]);
    let fake = Arc::new(FakeRelease::new());
    let stub = Arc::new(Stub {
        ci: Mutex::new(Ci::Green),
    });
    w.d.release_cmds.set_kit(Some(Kit {
        provider: fake.clone(),
        judge: stub.clone(),
        poll: Duration::from_millis(5),
    }));
    T { w, fake, stub }
}

pub(crate) fn call(
    d: &Arc<Daemon>,
    method: &str,
    who: &str,
    path: &str,
    body: Value,
) -> (u16, Value) {
    let d = d.clone();
    let (method, who, path) = (method.to_string(), who.to_string(), path.to_string());
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async move {
            use tower::ServiceExt;
            let req = axum::http::Request::builder()
                .method(method.as_str())
                .uri(path)
                .header("content-type", "application/json")
                .header("x-mason-as", who)
                .body(axum::body::Body::from(body.to_string()))
                .unwrap();
            let resp = mason_daemon::http::api_router(d)
                .oneshot(req)
                .await
                .unwrap();
            let status = resp.status().as_u16();
            let bytes = axum::body::to_bytes(resp.into_body(), 1 << 22)
                .await
                .unwrap();
            (
                status,
                serde_json::from_slice(&bytes).unwrap_or(Value::Null),
            )
        })
}

const LAST: &str = "/releases/last-attempt?project=scratch&train=scratch";

impl T {
    fn owner(&self, method: &str, path: &str, body: Value) -> (u16, Value) {
        call(&self.w.d, method, "brian", path, body)
    }

    fn start(&self, body: Value) -> (u16, Value) {
        let mut b = json!({"project": "scratch"});
        for (k, v) in body.as_object().unwrap() {
            b[k] = v.clone();
        }
        self.owner("POST", "/releases/start", b)
    }

    fn records(&self) -> Vec<BuildRecord> {
        let mut v: Vec<_> = self
            .w
            .d
            .world()
            .unwrap()
            .releases
            .values()
            .cloned()
            .collect();
        v.sort_by_key(|r| r.build);
        v
    }

    /// Wait for a build (it runs on its own thread) to reach `outcome`.
    fn until(&self, build: u64, outcome: ReleaseOutcome) -> BuildRecord {
        wait_for(&format!("build {build} to be {outcome:?}"), 60, || {
            self.records()
                .iter()
                .any(|r| r.build == build && r.outcome == Some(outcome))
        });
        self.records()
            .into_iter()
            .find(|r| r.build == build)
            .unwrap()
    }

    fn origin_tags(&self) -> Vec<String> {
        sh(&self.w.s.origin, &["tag", "--list"])
            .lines()
            .map(String::from)
            .collect()
    }

    fn set_ci(&self, ci: Ci) {
        *self.stub.ci.lock().unwrap() = ci;
    }
}

#[test]
fn exit_a_start_takes_the_default_version_and_the_next_build_number() {
    let t = rig();
    t.fake.script(Scenario::Ready);
    let (_, v) = t.owner("GET", "/releases/version?project=scratch", Value::Null);
    let default = v["default_version"].as_str().unwrap().to_string();
    let (code, r) = t.start(json!({}));
    assert_eq!(code, 200, "{r}");
    assert_eq!(r["build"], 1);
    assert_eq!(r["version"], default.as_str());
    assert_eq!(r["tag"], format!("v{default}-1"));
    let rec = t.until(1, ReleaseOutcome::Ready);
    // The reply names the build the event recorded.
    assert_eq!((rec.build, rec.version.as_str()), (1, default.as_str()));
    assert_eq!(rec.trigger, "owner");
    assert_eq!(t.records().len(), 1);
}

#[test]
fn exit_a_start_with_nothing_landed_needs_allow_empty_and_builds_the_same_code() {
    let t = rig();
    t.fake.script(Scenario::Ready);
    assert_eq!(t.start(json!({})).0, 200);
    t.until(1, ReleaseOutcome::Ready);
    let (code, r) = t.start(json!({}));
    assert_eq!(code, 409, "{r}");
    assert!(
        r["error"]
            .as_str()
            .unwrap()
            .contains("start with --allow-empty"),
        "{r}"
    );
    assert_eq!(t.records().len(), 1, "a refusal records nothing");
    let (code, r) = t.start(json!({"allow_empty": true}));
    assert_eq!(code, 200, "{r}");
    assert_eq!(r["build"], 2);
    t.until(2, ReleaseOutcome::Ready);
    // Same version, next number.
    let recs = t.records();
    assert_eq!(recs[0].version, recs[1].version);
}

#[test]
fn exit_a_version_below_the_public_one_is_refused_with_its_reason() {
    let t = rig();
    let pid = t.w.d.project_id_by_name("scratch").unwrap();
    t.w.d
        .emit(EventKind::ReleaseBuildCreated {
            project: pid,
            train: "scratch".into(),
            build: 9,
            version: "5.0.0".into(),
            tag: "v5.0.0-9".into(),
            base_sha: "abc".into(),
            trigger: "owner".into(),
            previous_build: None,
            last_public: None,
            landed: 0,
            incoming: 0,
            log_path: String::new(),
        })
        .unwrap();
    t.w.d
        .emit(EventKind::ReleaseOutcomeRecorded {
            project: pid,
            train: "scratch".into(),
            build: 9,
            outcome: ReleaseOutcome::Ready,
            errors: vec![],
        })
        .unwrap();
    t.w.d
        .emit(EventKind::ReleaseVisibilityChanged {
            project: pid,
            train: "scratch".into(),
            build: 9,
            visibility: ReleaseVisibility::Public,
            observed: "published".into(),
        })
        .unwrap();
    let before = t.records().len();
    let (code, r) = t.start(json!({"version": "4.0.0"}));
    assert_eq!(code, 409, "{r}");
    assert!(
        r["error"].as_str().unwrap().contains("above-last-public"),
        "{r}"
    );
    assert_eq!(t.records().len(), before);
    // The reason can be read after the reply is gone.
    let (_, last) = t.owner("GET", LAST, Value::Null);
    assert_eq!(last["attempt"]["reason"], r["error"]);
    // A different refusal replaces it, and a gate's refusal says which build it spent.
    t.set_ci(Ci::Red);
    let (code, r2) = t.start(json!({"version": "5.0.1"}));
    assert_eq!(code, 409, "{r2}");
    let (_, last) = t.owner("GET", LAST, Value::Null);
    assert_eq!(last["attempt"]["reason"], r2["error"]);
    assert_ne!(r["error"], r2["error"]);
    assert!(r2["build"].is_u64(), "{r2}");
    // The next attempt that is not refused clears what is kept.
    t.set_ci(Ci::Green);
    t.fake.script(Scenario::Ready);
    assert_eq!(t.start(json!({"version": "5.0.1"})).0, 200);
    let (_, last) = t.owner("GET", LAST, Value::Null);
    assert_eq!(last["attempt"], Value::Null);
}

#[test]
fn exit_a_retry_after_a_failure_after_upload_runs_the_failed_jobs_into_the_same_build() {
    let t = rig();
    t.fake.script(Scenario::FailedAfterUpload);
    assert_eq!(t.start(json!({})).0, 200);
    let rec = t.until(1, ReleaseOutcome::FailedAfterUpload);
    // The failure is the train's last attempt.
    let (_, last) = t.owner("GET", LAST, Value::Null);
    assert!(last["attempt"]["reason"].is_string(), "{last}");
    // A rate limit refuses the retry: no new build, and the reply says why.
    let limited = ErrorKind::RateLimited {
        retry_after_s: Some(1247),
    };
    t.fake.fail_next_rerun(limited, "API rate limit exceeded");
    let retry = format!("/releases/{}/retry", rec.id.0);
    let (code, r) = t.owner("POST", &retry, Value::Null);
    assert_eq!(code, 409, "{r}");
    assert_eq!(
        r["error"],
        "fake refused the rerun: rate limited, try again in 21 min"
    );
    let (_, last) = t.owner("GET", LAST, Value::Null);
    assert_eq!(last["attempt"]["reason"], r["error"]);
    assert_eq!(t.records(), std::slice::from_ref(&rec));
    assert_eq!(t.origin_tags(), std::slice::from_ref(&rec.tag));
    t.fake.script_after_rerun(Scenario::Ready);
    let (code, rr) = t.owner(
        "POST",
        &format!("/releases/{}/retry", rec.id.0),
        Value::Null,
    );
    assert_eq!(code, 200, "{rr}");
    assert_eq!(rr["mode"], "rerun");
    let after = t.until(1, ReleaseOutcome::Ready);
    assert_eq!(
        (after.id, after.version.as_str(), after.tag.as_str()),
        (rec.id, rec.version.as_str(), rec.tag.as_str())
    );
    assert_eq!(t.records().len(), 1, "no new build was recorded");
    assert_eq!(t.fake.reruns(), 1);
}

#[test]
fn exit_a_retry_the_provider_can_never_rerun_replies_with_the_new_build_and_why() {
    let t = rig();
    t.fake.script(Scenario::FailedAfterUpload);
    assert_eq!(t.start(json!({})).0, 200);
    let rec = t.until(1, ReleaseOutcome::FailedAfterUpload);
    t.fake.refuse_rerun();
    t.fake.script(Scenario::Ready);
    let (code, r) = t.owner("POST", &format!("/releases/{}/retry", rec.tag), Value::Null);
    assert_eq!(code, 200, "{r}");
    assert_eq!(
        (r["mode"].as_str(), r["build"].as_u64()),
        (Some("new-build"), Some(2))
    );
    let why = "fake cannot rerun build 1: this provider cannot run failed jobs again";
    assert_eq!(r["note"], format!("a new build, build 2: {why}"));
    assert_eq!(
        t.until(2, ReleaseOutcome::Ready).trigger,
        format!("retry: {why}")
    );
}

#[test]
fn exit_a_retry_after_a_failure_before_upload_is_a_new_build_of_the_same_version() {
    let t = rig();
    t.fake.script(Scenario::FailedBeforeUpload);
    assert_eq!(t.start(json!({})).0, 200);
    let rec = t.until(1, ReleaseOutcome::FailedBeforeUpload);
    t.fake.script(Scenario::Ready);
    let (code, r) = t.owner("POST", &format!("/releases/{}/retry", rec.tag), Value::Null);
    assert_eq!(code, 200, "{r}");
    assert_eq!(r["mode"], "new-build");
    assert_eq!(r["build"], 2);
    assert_eq!(r["version"], rec.version.as_str());
    t.until(2, ReleaseOutcome::Ready);
    assert_eq!(t.fake.reruns(), 0);
    // A build that is ready has nothing to retry, and says why.
    let id = t.records()[1].id.0;
    let (code, r) = t.owner("POST", &format!("/releases/{id}/retry"), Value::Null);
    assert_eq!(code, 409, "{r}");
    assert!(
        r["error"].as_str().unwrap().contains("nothing to retry"),
        "{r}"
    );
}

#[test]
fn exit_clear_failed_deletes_the_kept_draft_never_the_tag_and_a_retry_starts_a_new_build() {
    let t = rig();
    t.fake.script(Scenario::FailedAfterUpload);
    assert_eq!(t.start(json!({})).0, 200);
    let rec = t.until(1, ReleaseOutcome::FailedAfterUpload);
    assert!(t.origin_tags().contains(&rec.tag));
    let (code, r) = t.owner(
        "POST",
        "/releases/clear-failed",
        json!({"project": "scratch"}),
    );
    assert_eq!(code, 200, "{r}");
    assert_eq!(t.fake.deleted(), vec![rec.tag.clone()]);
    assert!(t.origin_tags().contains(&rec.tag), "the tag stays");
    assert_eq!(t.records()[0].visibility, ReleaseVisibility::Discarded);
    // Nothing is left to clear.
    let (code, r) = t.owner(
        "POST",
        "/releases/clear-failed",
        json!({"project": "scratch"}),
    );
    assert_eq!(code, 409, "{r}");
    // The jobs can no longer be run again: a retry is a new build.
    t.fake.script(Scenario::Ready);
    let (code, r) = t.owner(
        "POST",
        &format!("/releases/{}/retry", rec.id.0),
        Value::Null,
    );
    assert_eq!(code, 200, "{r}");
    assert_eq!(r["mode"], "new-build");
    assert_eq!(r["build"], 2);
    assert_eq!(r["version"], rec.version.as_str());
    assert_eq!(t.fake.reruns(), 0);
    t.until(2, ReleaseOutcome::Ready);
}

#[test]
fn clear_failed_only_marks_a_failure_before_upload_or_an_unconfirmed_one() {
    for (scenario, outcome) in [
        (
            Scenario::FailedBeforeUpload,
            ReleaseOutcome::FailedBeforeUpload,
        ),
        (Scenario::Unconfirmed, ReleaseOutcome::Unconfirmed),
    ] {
        let t = rig();
        t.fake.script(scenario);
        assert_eq!(t.start(json!({})).0, 200);
        t.until(1, outcome);
        let deleted = t.fake.deleted();
        let body = json!({"project": "scratch"});
        let (code, r) = t.owner("POST", "/releases/clear-failed", body.clone());
        assert_eq!(code, 200, "{r}");
        assert_eq!(r["build"], 1);
        assert_eq!(t.fake.deleted(), deleted, "nothing is deleted on the forge");
        assert_eq!(t.records()[0].visibility, ReleaseVisibility::Discarded);
        let (code, r) = t.owner("POST", "/releases/clear-failed", body);
        assert_eq!(code, 409, "{r}");
    }
}

#[test]
fn exit_cancel_stops_a_running_build_and_refuses_an_ended_one() {
    let t = rig();
    t.fake.script(Scenario::Running);
    let (code, r) = t.start(json!({}));
    assert_eq!(code, 200, "{r}");
    // Another start meanwhile is refused with why.
    let (code, r2) = t.start(json!({"allow_empty": true}));
    assert_eq!(code, 409, "{r2}");
    assert!(
        r2["error"].as_str().unwrap().contains("build in progress"),
        "{r2}"
    );
    let id = t.records()[0].id.0;
    let (code, c) = t.owner("POST", &format!("/releases/{id}/cancel"), Value::Null);
    assert_eq!(code, 200, "{c}");
    t.until(1, ReleaseOutcome::Cancelled);
    let (code, c) = t.owner("POST", &format!("/releases/{id}/cancel"), Value::Null);
    assert_eq!(code, 409, "{c}");
    assert!(
        c["error"].as_str().unwrap().contains("already ended"),
        "{c}"
    );
}

#[test]
fn exit_watch_shows_an_ended_build() {
    let t = rig();
    t.fake.script(Scenario::Ready);
    assert_eq!(t.start(json!({})).0, 200);
    let rec = t.until(1, ReleaseOutcome::Ready);
    let (code, w) = t.owner("POST", &format!("/releases/{}/watch", rec.tag), Value::Null);
    assert_eq!(code, 200, "{w}");
    assert_eq!(w["driving"], false);
    assert_eq!(w["record"]["outcome"], "ready");
    assert_eq!(t.owner("POST", "/releases/nope/watch", Value::Null).0, 404);
}

#[test]
fn exit_a_dry_run_creates_nothing_and_spends_no_build_number() {
    let t = rig();
    let head = sh(&t.w.s.origin, &["rev-parse", "main"]);
    let (code, r) = t.start(json!({"dry_run": true}));
    assert_eq!(code, 200, "{r}");
    assert_eq!(r["dry_run"], true);
    assert_eq!(r["ok"], true, "{r}");
    assert!(!r["would_run"].as_array().unwrap().is_empty(), "{r}");
    // The fake has no safe dry run: the plan only, and the reply says so.
    assert!(
        r["note"].as_str().unwrap().contains("no safe dry run"),
        "{r}"
    );
    assert_eq!(r["run"], Value::Null);
    assert_eq!(t.records().len(), 0);
    assert_eq!((t.fake.create_calls(), t.fake.runs_started()), (0, 0));
    assert!(t.origin_tags().is_empty());
    assert_eq!(
        sh(&t.w.s.origin, &["rev-parse", "main"]),
        head,
        "no bump commit"
    );
    // A refusing gate is reported, not raised, and nothing is run.
    t.set_ci(Ci::Red);
    let (code, r) = t.start(json!({"dry_run": true}));
    assert_eq!(code, 200, "{r}");
    assert_eq!(r["ok"], false);
    assert!(r["gates"].to_string().contains("\"ok\":false"), "{r}");
    assert_eq!(t.records().len(), 0);
    assert_eq!(t.fake.runs_started(), 0);
    // The build number the first real start gets is still 1.
    t.set_ci(Ci::Green);
    t.fake.script(Scenario::Ready);
    let (_, s) = t.start(json!({}));
    assert_eq!(s["build"], 1);
}

#[test]
fn exit_every_release_command_is_the_owners_alone() {
    let t = rig();
    for (method, path, body) in [
        ("POST", "/releases/start", json!({"project": "scratch"})),
        (
            "POST",
            "/releases/start",
            json!({"project": "scratch", "dry_run": true}),
        ),
        (
            "POST",
            "/releases/clear-failed",
            json!({"project": "scratch"}),
        ),
        ("POST", "/releases/1/cancel", Value::Null),
        ("POST", "/releases/1/retry", Value::Null),
        ("POST", "/releases/1/watch", Value::Null),
    ] {
        for who in ["viewer", ""] {
            let (code, r) = call(&t.w.d, method, who, path, body.clone());
            assert_eq!(code, 403, "{path} as {who:?}: {r}");
            assert!(
                r["error"].as_str().unwrap().contains("only the owner can"),
                "{r}"
            );
        }
    }
    assert_eq!(t.records().len(), 0);
    assert_eq!(t.fake.create_calls(), 0);
}
