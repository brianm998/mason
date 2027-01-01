// SPDX-License-Identifier: GPL-3.0-or-later

//! The `github-actions` release provider against recorded GitHub API responses (task 1689).

use mason_adapter_api::http::Recorded;
use mason_adapter_api::release_provider::*;
use mason_adapter_api::service::ErrorKind;
use mason_adapters::github::{iso_ms, GitHub, TokenRef};
use mason_adapters::github_release::*;
use std::path::Path;
use std::sync::Arc;

const SHA: &str = "1111111111111111111111111111111111111111";

fn fixture(name: &str) -> String {
    std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/github_release")
            .join(name),
    )
    .unwrap()
}

fn train(dispatch: bool) -> Train {
    let step = |a: &str, b: &str| (a.to_string(), b.to_string());
    Train {
        workflows: vec![
            TrainWorkflow {
                file: "ios.yml".into(),
                required: true,
            },
            TrainWorkflow {
                file: "store.yml".into(),
                required: false,
            },
        ],
        dispatch,
        inputs: TrainInputs {
            version: Some("version".into()),
            build: Some("build".into()),
            git_ref: Some("ref".into()),
            dry_run: Some("dry_run".into()),
        },
        steps: vec![
            step("Build", "build"),
            step("Upload to TestFlight", "destinations:testflight"),
            step("Upload to store", "destinations:store"),
            step("Create draft", "draft"),
        ],
    }
}

struct P {
    p: GitHubRelease,
    http: Arc<Recorded>,
    _d: tempfile::TempDir,
}

fn provider(script: &str, dispatch: bool) -> P {
    provider_of(&fixture(script), dispatch)
}

/// [`provider`] over a script given as text.
fn provider_of(script: &str, dispatch: bool) -> P {
    let d = tempfile::tempdir().unwrap();
    let tok = d.path().join("token");
    std::fs::write(&tok, "ghp_recorded_test_token\n").unwrap();
    let http = Arc::new(Recorded::from_json(script).unwrap());
    let gh = GitHub::new(
        http.clone(),
        "https://api.github.com",
        "o/r",
        TokenRef::File(tok),
    );
    let p = GitHubRelease::new(gh, train(dispatch), d.path().join("scratch"), "main".into());
    P { p, http, _d: d }
}

fn run_at(since_ms: u64) -> RunRef {
    RunRef(format!(
        "{{\"tag\":\"v1.0-1\",\"sha\":\"{SHA}\",\"since_ms\":{since_ms}}}"
    ))
}

fn dest(e: &RunEvidence, name: &str) -> DestinationState {
    e.destinations
        .iter()
        .find(|d| d.name == name)
        .unwrap()
        .state
}

#[test]
fn green_run_is_ready() {
    let t = provider("green.json", false);
    let e = t.p.outcome(&run_at(0)).unwrap();
    assert_eq!(classify(&e), Some(Outcome::Ready));
    assert_eq!(dest(&e, "testflight"), DestinationState::Confirmed);
    assert!(e.upload_started && e.draft_complete);
    let s = t.p.poll(&run_at(0)).unwrap();
    assert_eq!(s.state, RunState::Succeeded);
    assert!(s.warnings.is_empty(), "{:?}", s.warnings);
    let names: Vec<&str> = s.steps.iter().map(|x| x.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "build",
            "destinations:testflight",
            "destinations:store",
            "draft"
        ]
    );
}

/// Task 4295: the jobs of an ended build are answered from what was read while following it.
#[test]
fn an_ended_builds_jobs_are_answered_without_another_read() {
    let script = fixture("green.json").replace(
        r#""name": "build","#,
        r#""name": "build", "labels": ["macos-15"],
           "started_at": "2026-12-05T10:00:00Z", "completed_at": "2026-12-05T10:30:00Z","#,
    );
    let t = provider_of(&script, false);
    // An address no other test uses: what is kept is kept for the process.
    let run = run_at(1);
    assert_eq!(t.p.ran_jobs(&run).unwrap(), None);
    t.p.outcome(&run).unwrap();
    let reads = t.http.requests().len();
    let jobs = t.p.ran_jobs(&run).unwrap().expect("kept");
    assert_eq!(t.http.requests().len(), reads);
    let at = iso_ms("2026-12-05T10:00:00Z");
    // The other workflow's job says nothing of when it ran, so it is left out.
    assert_eq!(
        jobs,
        [RanJob {
            labels: vec!["macos-15".into()],
            started_ms: at,
            ended_ms: at + 30 * 60_000,
        }]
    );
}

#[test]
fn red_before_upload() {
    let t = provider("red_before_upload.json", false);
    let e = t.p.outcome(&run_at(0)).unwrap();
    assert!(!e.upload_started);
    assert_eq!(classify(&e), Some(Outcome::FailedBeforeUpload));
}

#[test]
fn red_after_upload() {
    let t = provider("red_after_upload.json", false);
    let e = t.p.outcome(&run_at(0)).unwrap();
    assert!(e.upload_started);
    assert_eq!(dest(&e, "testflight"), DestinationState::Failed);
    assert_eq!(classify(&e), Some(Outcome::FailedAfterUpload));
}

#[test]
fn best_effort_store_red_is_a_warning_not_an_outcome() {
    let t = provider("best_effort_store_red.json", false);
    let e = t.p.outcome(&run_at(0)).unwrap();
    assert_eq!(classify(&e), Some(Outcome::Ready));
    assert!(e
        .destinations
        .iter()
        .all(|d| d.state != DestinationState::Failed));
    let s = t.p.poll(&run_at(0)).unwrap();
    assert!(
        s.warnings.iter().any(|w| w.contains("store.yml")),
        "{:?}",
        s.warnings
    );
}

#[test]
fn reused_tag_old_red_run_does_not_latch() {
    let t = provider("reused_tag_old_red.json", false);
    // Started after the old red run, before the new one: only the new one counts.
    let e =
        t.p.outcome(&run_at(iso_ms("2026-12-03T00:00:00Z")))
            .unwrap();
    assert_eq!(classify(&e), Some(Outcome::Ready));
    // Started after both: no run is seen yet, and the old red one is not taken for it.
    let e =
        t.p.outcome(&run_at(iso_ms("2026-12-06T00:00:00Z")))
            .unwrap();
    assert_eq!(e.run, RunEnd::Running);
    assert_eq!(classify(&e), None);
    // Without a start (a resume) the newest run is taken, not the old one.
    let e = t.p.outcome(&run_at(0)).unwrap();
    assert_eq!(classify(&e), Some(Outcome::Ready));
}

#[test]
fn cancelled_run() {
    let t = provider("cancelled.json", false);
    let e = t.p.outcome(&run_at(0)).unwrap();
    assert_eq!(classify(&e), Some(Outcome::Cancelled));
}

#[test]
fn visibility_draft_published_missing() {
    let t = provider("visibility.json", false);
    assert_eq!(t.p.visibility("v1.0-1").unwrap(), Visibility::Draft);
    assert_eq!(t.p.visibility("v1.0-2").unwrap(), Visibility::Published);
    // A draft and a published release of one tag: published wins.
    assert_eq!(t.p.visibility("v1.0-3").unwrap(), Visibility::Published);
    assert_eq!(t.p.visibility("v9").unwrap(), Visibility::Missing);
    // Asked together they are the same, from one listing.
    let before = t.http.requests().len();
    let tags = ["v1.0-1", "v1.0-2", "v1.0-3", "v9"].map(String::from);
    let all: Vec<_> = t.p.visibilities(&tags).into_iter().flatten().collect();
    assert_eq!(
        all,
        [
            Visibility::Draft,
            Visibility::Published,
            Visibility::Published,
            Visibility::Missing
        ]
    );
    assert_eq!(t.http.requests().len(), before + 1);
}

#[test]
fn delete_draft_refuses_published() {
    let t = provider("visibility.json", false);
    for tag in ["v1.0-2", "v1.0-3"] {
        let e = t.p.delete_draft(tag, DeleteBy::Owner).unwrap_err();
        assert_eq!(e.kind, ErrorKind::Invalid, "{tag}");
    }
    assert!(t.http.requests().iter().all(|r| r.method != "DELETE"));
    assert_eq!(
        t.p.delete_draft("v9", DeleteBy::Owner).unwrap_err().kind,
        ErrorKind::NotFound
    );
    t.p.delete_draft("v1.0-1", DeleteBy::Owner).unwrap();
    let dels: Vec<_> = t
        .http
        .requests()
        .into_iter()
        .filter(|r| r.method == "DELETE")
        .collect();
    assert_eq!(dels.len(), 1);
    assert!(dels[0].url.ends_with("/releases/7"));
}

#[test]
fn the_runner_deletes_only_its_failed_before_upload_draft() {
    let t = provider("delete_runner.json", false);
    t.p.delete_draft("v1.0-1", DeleteBy::RunnerFailedBeforeUpload)
        .unwrap();
}

#[test]
fn plan_does_not_dispatch() {
    let t = provider("plan.json", true);
    let r = ReleaseRef {
        version: "1.0".into(),
        build: 1,
        sha: SHA.into(),
        tag: "v1.0-1".into(),
    };
    let p = t.p.plan(&r).unwrap();
    assert_eq!(p.would_run.len(), 2);
    assert_eq!(p.missing.len(), 1, "{:?}", p.missing);
    assert!(t.http.requests().iter().all(|r| r.method == "GET"));
}

#[test]
fn dispatch_sends_the_trains_input_names_and_a_tag_push_sends_nothing() {
    let r = ReleaseRef {
        version: "1.0".into(),
        build: 7,
        sha: SHA.into(),
        tag: "v1.0-7".into(),
    };
    let t = provider("dispatch.json", true);
    let run = t.p.start(&r).unwrap();
    let posts = t.http.requests();
    assert_eq!(posts.len(), 2);
    let body = posts[0].body.clone().unwrap();
    for want in [
        "\"ref\":\"v1.0-7\"",
        "\"version\":\"1.0\"",
        "\"build\":\"7\"",
    ] {
        assert!(body.contains(want), "{body}");
    }
    assert!(run.0.contains("since_ms"));
    let t = provider("dispatch.json", false);
    t.p.start(&r).unwrap();
    assert!(t.http.requests().is_empty());
}

fn dry_ref() -> ReleaseRef {
    ReleaseRef {
        version: "1.0".into(),
        build: 7,
        sha: SHA.into(),
        tag: "v1.0-7".into(),
    }
}

fn posts(t: &P) -> Vec<String> {
    t.http
        .requests()
        .iter()
        .filter(|r| r.url.ends_with("/dispatches"))
        .map(|r| r.body.clone().unwrap())
        .collect()
}

#[test]
fn dry_run_dispatches_on_the_base_branch_never_a_sha() {
    let t = provider("dry_run.json", true);
    let run = t.p.start_dry_run(&dry_ref()).unwrap().unwrap();
    let bodies = posts(&t);
    assert_eq!(bodies.len(), 2);
    for b in &bodies {
        let v: serde_json::Value = serde_json::from_str(b).unwrap();
        assert_eq!(v["ref"], "main", "{b}");
        assert_ne!(v["ref"], SHA, "{b}");
        assert_eq!(v["inputs"]["ref"], SHA, "{b}");
        assert_eq!(v["inputs"]["dry_run"], "true", "{b}");
    }
    assert!(run.0.contains(SHA));
    assert!(t.http.unused().is_empty());
}

#[test]
fn dry_run_refuses_a_moved_branch_tip() {
    let t = provider("dry_run_moved.json", true);
    let e = t.p.start_dry_run(&dry_ref()).unwrap_err();
    assert_eq!(e.kind, ErrorKind::Invalid);
    assert!(e.detail.contains("main"), "{}", e.detail);
    assert!(posts(&t).is_empty());
}

#[test]
fn artifacts_carry_size_and_sha256() {
    let t = provider("artifacts.json", false);
    let a = t.p.artifacts(&run_at(0)).unwrap();
    assert_eq!(a.len(), 2);
    assert_eq!(a[0].name, "app.ipa");
    assert_eq!(a[0].size, 1234);
    assert_eq!(a[0].sha256.as_deref(), Some("ab".repeat(32).as_str()));
    // No digest from GitHub: the asset is downloaded and hashed (sha256 of "hello").
    assert_eq!(a[1].name, "notes.txt");
    assert_eq!(
        a[1].sha256.as_deref(),
        Some("2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824")
    );
}

#[test]
fn create_draft_makes_one_draft_that_a_re_run_finds_and_is_never_latest() {
    let r = ReleaseRef {
        version: "1.0".into(),
        build: 7,
        sha: SHA.into(),
        tag: "v1.0-7".into(),
    };
    let t = provider("create_draft.json", false);
    let first = t.p.create_draft(&r).unwrap();
    assert_eq!((first.created, first.id), (true, Some(77)));
    let again = t.p.create_draft(&r).unwrap();
    assert_eq!((again.created, again.id), (false, Some(77)));
    let reqs = t.http.requests();
    let posts: Vec<_> = reqs.iter().filter(|q| q.method == "POST").collect();
    assert_eq!(posts.len(), 1, "created once");
    let body: serde_json::Value = serde_json::from_str(posts[0].body.as_ref().unwrap()).unwrap();
    assert_eq!(body["tag_name"], "v1.0-7");
    assert_eq!(body["name"], "1.0 (build 7)");
    assert_eq!(body["draft"], true);
    assert_eq!(body["make_latest"], "false");
    assert_eq!(body["target_commitish"], SHA);
    assert!(t.http.unused().is_empty(), "{:?}", t.http.unused());
}

#[test]
fn draft_assets_carry_name_size_sha256_and_url_and_change_nothing() {
    let t = provider("draft_assets.json", false);
    let a = t.p.draft_assets("v1.0-4").unwrap();
    assert_eq!(a.len(), 2);
    assert_eq!(a[0].name, "App-1.0.dmg");
    assert_eq!(a[0].size, 4096);
    assert_eq!(a[0].sha256.as_deref(), Some("ab".repeat(32).as_str()));
    assert_eq!(a[0].url, "https://example.test/dl/App-1.0.dmg");
    assert_eq!(a[1].name, "App-1.0.dmg.minisig");
    assert!(t.p.draft_assets("v9").unwrap().is_empty());
    assert!(t.http.requests().iter().all(|r| r.method == "GET"));
}

fn patches(t: &P) -> Vec<serde_json::Value> {
    t.http
        .requests()
        .iter()
        .filter(|q| q.method == "PATCH")
        .map(|q| serde_json::from_str(q.body.as_ref().unwrap()).unwrap())
        .collect()
}

#[test]
fn set_notes_sends_the_tag_with_the_body() {
    let t = provider("set_notes.json", false);
    t.p.set_notes("v1.0-7", "notes").unwrap();
    let p = patches(&t);
    assert_eq!(p.len(), 1);
    assert_eq!(p[0]["tag_name"], "v1.0-7");
    assert_eq!(p[0]["body"], "notes");
    assert_eq!(p[0]["target_commitish"], SHA);
}

#[test]
fn an_untagged_draft_is_found_by_its_name_and_repaired() {
    let t = provider("untagged_draft.json", false);
    assert_eq!(t.p.visibility("v1.0-7").unwrap(), Visibility::Draft);
    let p = patches(&t);
    assert_eq!(p[0]["tag_name"], "v1.0-7");
    // The notes edit finds it too, and still sends the tag.
    t.p.set_notes("v1.0-7", "n").unwrap();
    let p = patches(&t);
    assert!(p.iter().all(|b| b["tag_name"] == "v1.0-7"), "{p:?}");
    // Another build's untagged draft is left alone.
    assert_eq!(
        t.p.visibility("v1.0-8").unwrap_or(Visibility::Missing),
        Visibility::Missing
    );
}

/// Every `POST .../cancel` sent, by run id.
fn cancelled_runs(t: &P) -> Vec<String> {
    t.http
        .requests()
        .iter()
        .filter_map(|r| r.url.strip_suffix("/cancel"))
        .map(|u| u.rsplit('/').next().unwrap().to_string())
        .collect()
}

#[test]
fn a_dispatch_train_follows_its_dispatched_run_whichever_id_is_higher() {
    for script in [
        "both_triggers_push_newer.json",
        "both_triggers_dispatch_newer.json",
    ] {
        let t = provider(script, true);
        let e = t.p.outcome(&run_at(0)).unwrap();
        assert_eq!(e.run, RunEnd::Running, "{script}");
        assert_eq!(classify(&e), None, "{script}");
        assert_eq!(dest(&e, "testflight"), DestinationState::Unconfirmed);
        assert_eq!(
            t.p.poll(&run_at(0)).unwrap().state,
            RunState::Running,
            "{script}"
        );
        let e =
            t.p.delete_draft("v1.0-1", DeleteBy::RunnerFailedBeforeUpload)
                .unwrap_err();
        assert_eq!(e.kind, ErrorKind::Invalid, "{script}");
        assert!(t.http.requests().iter().all(|r| r.method == "GET"));
    }
}

#[test]
fn a_dispatch_train_with_only_the_push_run_listed_is_pending_and_not_located() {
    let t = provider("push_run_only.json", true);
    let s = t.p.poll(&run_at(0)).unwrap();
    assert_eq!(s.state, RunState::Pending);
    assert!(s.jobs.is_empty() && s.steps.is_empty(), "{:?}", s.jobs);
    assert_eq!(t.p.outcome(&run_at(0)).unwrap().run, RunEnd::Running);
    // A restart between the tag push and the dispatch must dispatch, not adopt the push run.
    assert_eq!(t.p.locate("v1.0-1", SHA).unwrap(), None);
    assert_eq!(t.p.resume("v1.0-1").unwrap(), None);
    // A run of the tag exists all the same: the draft is not deleted as never started.
    for by in [
        DeleteBy::RunnerNeverStarted,
        DeleteBy::RunnerFailedBeforeUpload,
    ] {
        let e = t.p.delete_draft("v1.0-1", by).unwrap_err();
        assert_eq!(e.kind, ErrorKind::Invalid, "{by:?}");
    }
    assert!(t.http.requests().iter().all(|r| r.method == "GET"));
}

#[test]
fn a_tag_push_train_follows_the_push_run() {
    // The same listing, read by a tag-fired train: the dispatched run is not its build.
    let t = provider("both_triggers_push_newer.json", false);
    assert_eq!(t.p.outcome(&run_at(0)).unwrap().run, RunEnd::Succeeded);
    assert!(t.p.locate("v1.0-1", SHA).unwrap().is_some());
    let t = provider("push_run_only.json", false);
    assert_eq!(t.p.outcome(&run_at(0)).unwrap().run, RunEnd::Succeeded);
    assert!(t.p.resume("v1.0-1").unwrap().is_some());
}

#[test]
fn build_5_ends_by_the_dispatched_runs_result() {
    let t = provider("build_5.json", true);
    // Only the stand-down push run is listed.
    let e = t.p.outcome(&run_at(0)).unwrap();
    assert_eq!(classify(&e), None);
    // The dispatched run shows up, still going.
    let e = t.p.outcome(&run_at(0)).unwrap();
    assert_eq!(classify(&e), None);
    let e = t.p.outcome(&run_at(0)).unwrap();
    assert_eq!(classify(&e), Some(Outcome::Ready));
    assert!(e.upload_started && e.draft_complete);
    assert!(t.http.requests().iter().all(|r| r.method == "GET"));
}

#[test]
fn cancel_stops_the_push_run_of_the_tag_too() {
    let t = provider("cancel_both.json", true);
    assert!(t.p.cancel(&run_at(0)).unwrap());
    assert_eq!(cancelled_runs(&t), ["202", "201"]);
    // One run that ended meanwhile does not leave the other going.
    let t = provider("cancel_one_gone.json", true);
    assert!(t.p.cancel(&run_at(0)).is_err());
    assert_eq!(cancelled_runs(&t), ["202", "201"]);
}

/// The djukebox run (task 3734): one job uploaded, three were never taken by a runner, and the
/// job that needed them was skipped.
#[test]
fn a_run_cancelled_only_for_want_of_a_runner_failed_and_says_which_jobs() {
    let t = provider("runnerless.json", false);
    let e = t.p.outcome(&run_at(0)).unwrap();
    assert_eq!(e.run, RunEnd::Failed);
    assert!(e.upload_started);
    let f = t.p.failures(&run_at(0)).unwrap().unwrap();
    assert_eq!(f.runs.len(), 1);
    assert_eq!((f.runs[0].id.as_str(), f.runs[0].attempt), ("101", 1));
    let got: Vec<(&str, Option<&str>)> = f.runs[0]
        .failed
        .iter()
        .map(|j| (j.name.as_str(), j.infra.as_deref()))
        .collect();
    assert_eq!(
        got,
        [
            ("iOS App", Some(NEVER_GOT_A_RUNNER)),
            ("macOS App", Some(NEVER_GOT_A_RUNNER)),
            ("Server", Some(NEVER_GOT_A_RUNNER)),
        ]
    );
    t.p.rerun_failed(&run_at(0)).unwrap();
    let posts: Vec<_> = t
        .http
        .requests()
        .into_iter()
        .filter(|q| q.method == "POST")
        .collect();
    assert_eq!(posts.len(), 1);
    assert!(posts[0].url.ends_with("/runs/101/rerun-failed-jobs"));
}

/// The failed `build` job of `red_before_upload.json` with these annotations, and the requests
/// made for them after its failures were asked for twice.
fn failed_with(annotations: serde_json::Value) -> (FailedJob, usize) {
    let mut script: serde_json::Value =
        serde_json::from_str(&fixture("red_before_upload.json")).unwrap();
    script.as_array_mut().unwrap().push(serde_json::json!({
        "method": "GET", "url": "/check-runs/501/annotations", "repeat": true,
        "response": {"status": 200, "body": annotations}
    }));
    let t = provider_of(&script.to_string(), false);
    t.p.failures(&run_at(0)).unwrap().unwrap();
    let mut f = t.p.failures(&run_at(0)).unwrap().unwrap();
    let asked = t
        .http
        .requests()
        .iter()
        .filter(|q| q.url.contains("/annotations"))
        .count();
    (f.runs[0].failed.remove(0), asked)
}

fn note(level: &str, message: &str) -> serde_json::Value {
    serde_json::json!({"annotation_level": level, "message": message})
}

/// Task 4334: the job's own error, not a warning and not the line that only says it failed.
#[test]
fn a_failed_job_carries_its_first_useful_error() {
    let (job, asked) = failed_with(serde_json::json!([
        note("warning", "Node.js 20 actions are deprecated."),
        note("failure", "Process completed with exit code 1."),
        note(
            "failure",
            "Missing macOS App Store secrets: MAC_APP_PROFILE_BASE64"
        ),
        note("failure", "a later error"),
    ]));
    assert_eq!(
        job.error.as_deref(),
        Some("Missing macOS App Store secrets: MAC_APP_PROFILE_BASE64")
    );
    assert_eq!(asked, 1, "read once per attempt");
}

#[test]
fn a_failed_job_without_a_useful_annotation_has_no_error() {
    let (job, _) = failed_with(serde_json::json!([
        note("notice", "built"),
        note("failure", "Process completed with exit code 65."),
    ]));
    assert_eq!((job.name.as_str(), job.error), ("build", None));
    // Annotations that cannot be read.
    let t = provider("red_before_upload.json", false);
    let f = t.p.failures(&run_at(0)).unwrap().unwrap();
    assert_eq!(f.runs[0].failed[0].error, None);
}

/// Task 3806: the job mapped to `draft` ran and failed beside jobs no runner took. It is marked
/// as filling the draft, unless a destination upload ran in the same run.
#[test]
fn a_failed_draft_job_is_marked_unless_a_destination_upload_ran() {
    let mut script: serde_json::Value = serde_json::from_str(&fixture("runnerless.json")).unwrap();
    for r in script.as_array_mut().unwrap() {
        let Some(jobs) = r
            .pointer_mut("/response/body/jobs")
            .and_then(|j| j.as_array_mut())
        else {
            continue;
        };
        for j in jobs.iter_mut().filter(|j| j["id"] == 599) {
            j["name"] = "Create draft".into();
            j["conclusion"] = "failure".into();
            j["steps"] = serde_json::json!(
                [{"name": "Collect", "status": "completed", "conclusion": "failure"}]
            );
        }
    }
    let marked = |script: &serde_json::Value| {
        let t = provider_of(&script.to_string(), false);
        let f = t.p.failures(&run_at(0)).unwrap().unwrap();
        let failed = &f.runs[0].failed;
        let draft = failed.iter().find(|j| j.name == "Create draft").unwrap();
        (draft.fills_draft, only_for_want_of_a_runner(failed))
    };
    // The failed step is named and the job's log end is read (task 3853).
    let mut logged = script.clone();
    logged.as_array_mut().unwrap().push(serde_json::json!({
        "method": "GET", "url": "/actions/jobs/599/logs", "repeat": true,
        "response": {"status": 200, "body": "first\nerror: last"}
    }));
    let t = provider_of(&logged.to_string(), false);
    let f = t.p.failures(&run_at(0)).unwrap().unwrap();
    let draft = f.runs[0].failed.iter().find(|j| j.name == "Create draft");
    assert_eq!(draft.unwrap().step.as_deref(), Some("Collect"));
    let log = t.p.failed_job_log(&run_at(0), "Create draft").unwrap();
    assert!(log.unwrap().contains("error: last"));
    assert_eq!(t.p.failed_job_log(&run_at(0), "no such job").unwrap(), None);
    // The fixture's first job uploaded to TestFlight.
    assert_eq!(marked(&script), (false, false));
    for r in script.as_array_mut().unwrap() {
        if let Some(jobs) = r
            .pointer_mut("/response/body/jobs")
            .and_then(|j| j.as_array_mut())
        {
            jobs.retain(|j| j["id"] != 501);
        }
    }
    assert_eq!(marked(&script), (true, true));
    let t = provider_of(&script.to_string(), false);
    assert_eq!(t.p.outcome(&run_at(0)).unwrap().run, RunEnd::Failed);
}

/// A job cancelled while still queued has no steps either: without GitHub saying no runner took
/// it, the run stays cancelled and nothing is rerun.
#[test]
fn a_cancel_of_queued_jobs_is_not_taken_for_a_missing_runner() {
    let t = provider("cancelled_queued.json", false);
    let e = t.p.outcome(&run_at(0)).unwrap();
    assert_eq!(e.run, RunEnd::Cancelled);
    let f = t.p.failures(&run_at(0)).unwrap().unwrap();
    assert_eq!(f.runs[0].failed[0].infra.as_deref(), Some("cancelled"));
    t.p.rerun_failed(&run_at(0)).unwrap();
    assert!(t.http.requests().iter().all(|q| q.method == "GET"));
}

/// The djukebox shape (task 4333): the uploading job removed unless `uploaded`, one job failing
/// on its own, the others never taken by a runner.
fn beside_a_failure(uploaded: bool) -> String {
    let mut script: serde_json::Value = serde_json::from_str(&fixture("runnerless.json")).unwrap();
    for r in script.as_array_mut().unwrap() {
        if let Some(c) = r.pointer_mut("/response/body/workflow_runs/0/conclusion") {
            *c = "failure".into();
        }
        let Some(jobs) = r
            .pointer_mut("/response/body/jobs")
            .and_then(|j| j.as_array_mut())
        else {
            continue;
        };
        jobs.retain(|j| uploaded || j["id"] != 501);
        for j in jobs.iter_mut().filter(|j| j["id"] == 599) {
            j["name"] = "Lint".into();
            j["conclusion"] = "failure".into();
            j["steps"] = serde_json::json!(
                [{"name": "Run", "status": "completed", "conclusion": "failure"}]
            );
        }
    }
    script.as_array_mut().unwrap().push(serde_json::json!({
        "method": "POST", "url": "/rerun", "repeat": true,
        "response": {"status": 201, "body": {}}
    }));
    script.to_string()
}

fn posted_urls(t: &P) -> Vec<String> {
    t.http
        .requests()
        .into_iter()
        .filter(|q| q.method == "POST")
        .map(|q| q.url)
        .collect()
}

#[test]
fn a_job_rerun_asks_for_that_job_only() {
    let t = provider_of(&beside_a_failure(false), false);
    // The job that ran is named first and is passed over; one job is asked for per run.
    let names = ["Lint", "iOS App", "Server"].map(String::from);
    let asked = t.p.rerun_jobs(&run_at(0), &names).unwrap();
    assert_eq!(asked, [("101".to_string(), "iOS App".to_string())]);
    let got = posted_urls(&t);
    assert_eq!(got.len(), 1, "{got:?}");
    assert!(got[0].ends_with("/actions/jobs/502/rerun"), "{got:?}");
}

#[test]
fn a_job_rerun_is_refused_when_a_dependant_could_upload_again() {
    let t = provider_of(&beside_a_failure(true), false);
    let e =
        t.p.rerun_jobs(&run_at(0), &["iOS App".to_string()])
            .unwrap_err();
    assert_eq!(e.kind, ErrorKind::Invalid);
    assert!(posted_urls(&t).is_empty());
}

/// Two red workflows: a refusal before anything is accepted is an error, one after is told.
#[test]
fn a_rerun_refused_after_another_was_accepted_is_reported_not_failed() {
    let red = |id: u64, file: &str, post: u16| {
        serde_json::json!([
            {"method": "GET", "url": format!("/actions/workflows/{file}/runs"), "repeat": true,
             "response": {"status": 200, "body": {"workflow_runs": [{
                "id": id, "name": file, "head_sha": SHA, "head_branch": "v1.0-1",
                "event": "push", "created_at": "2026-12-22T10:00:00Z",
                "status": "completed", "conclusion": "failure",
                "html_url": "https://example.test/run", "run_attempt": 1}]}}},
            {"method": "GET", "url": format!("/actions/runs/{id}/jobs"), "repeat": true,
             "response": {"status": 200, "body": {"jobs": []}}},
            {"method": "POST", "url": format!("/actions/runs/{id}/rerun-failed-jobs"),
             "repeat": true, "response": {"status": post, "body": {}}},
        ])
    };
    let script = |first: u16, second: u16| {
        let mut all = red(101, "ios.yml", first).as_array().unwrap().clone();
        all.extend(red(202, "store.yml", second).as_array().unwrap().clone());
        serde_json::Value::Array(all).to_string()
    };
    let t = provider_of(&script(201, 503), false);
    let done = t.p.rerun_reporting(&run_at(0)).unwrap();
    assert!(done.accepted && done.run == run_at(0), "{done:?}");
    assert_eq!(done.refused.len(), 1);
    assert_eq!(done.refused[0].0, "store.yml");
    assert_eq!(done.refused[0].1.kind, ErrorKind::Unavailable);
    // The automatic rerun still takes a partial one for a refusal.
    assert!(t.p.rerun_failed(&run_at(0)).is_err());

    let t = provider_of(&script(503, 201), false);
    assert!(t.p.rerun_reporting(&run_at(0)).is_err());
    assert!(t
        .http
        .requests()
        .iter()
        .all(|q| !q.url.contains("/runs/202/rerun")));
}

/// One required and one best-effort workflow, as `(file, text)`.
fn workflows(ios: &str, store: &str) -> Vec<(String, String)> {
    vec![
        ("ios.yml".to_string(), ios.to_string()),
        ("store.yml".to_string(), store.to_string()),
    ]
}

fn checked(steps: &[(&str, &str)], files: &[(String, String)]) -> NameCheck {
    let mut t = provider("green.json", false);
    t.p.train.steps = steps
        .iter()
        .map(|(a, b)| (a.to_string(), b.to_string()))
        .collect();
    t.p.check_step_names(files).unwrap()
}

const STORE: &str = "jobs:\n  store:\n    steps:\n      - name: Upload to store\n";

#[test]
fn a_step_name_no_workflow_has_is_named() {
    let ios = "name: ios\non:\n  push:\n    tags: ['v*']\njobs:\n  assemble:\n    name: Upload installers to MASON's draft\n    runs-on: macos\n    steps:\n      - name: Build\n        run: make\n";
    let n = checked(
        &[
            ("Publish Release (draft)", "draft"),
            ("Build", "build"),
            ("Notarize", "build"),
            ("Upload to TestFlight", "destinations:testflight"),
            ("Upload to store", "destinations:store"),
        ],
        &workflows(ios, STORE),
    );
    assert_eq!(
        n.refused,
        ["Publish Release (draft)", "Upload to TestFlight"]
    );
    assert_eq!(n.missing, ["Notarize"]);
    assert_eq!(n.jobs, ["Upload installers to MASON's draft"]);
    assert!(n.unread.is_empty(), "{:?}", n.unread);
    // A second alias of a destination or of the draft that is there is only told.
    let n = checked(
        &[
            ("Old draft", "draft"),
            ("Build", "draft"),
            ("Old upload", "destinations:store"),
            ("Upload to store", "destinations:store"),
        ],
        &workflows(ios, STORE),
    );
    assert!(n.refused.is_empty(), "{n:?}");
    assert_eq!(n.missing, ["Old draft", "Old upload"]);
    // The draft is filled by a required workflow only.
    let n = checked(&[("Upload to store", "draft")], &workflows(ios, STORE));
    assert_eq!(n.refused, ["Upload to store"]);
    // A workflow that is not understood or not there refuses nothing.
    for bad in [
        "jobs: {a: {steps: []}}\n",
        "jobs:\n  a: *base\n",
        "on: push\n",
    ] {
        let n = checked(&[("Gone", "draft")], &workflows(bad, STORE));
        assert!(n.refused.is_empty() && !n.unread.is_empty(), "{bad}: {n:?}");
    }
    let n = checked(&[("Gone", "draft")], &[]);
    assert!(n.refused.is_empty() && n.unread.len() == 2, "{n:?}");
}

#[test]
fn job_ids_job_names_and_step_names_all_count() {
    let ios = r#"# SPDX-License-Identifier: GPL-3.0-or-later
jobs:
  by-id:
    name: "By \"job\" name" # a comment
    needs:
      - other
    strategy:
      matrix:
        os: [a, b]
    steps:
    - uses: actions/checkout@v4
    - run: |
        jobs:
          - name: not a step
    - name: 'It''s a step'
      with:
        paths:
          - name: nested
    -
      name: After a bare dash
  plain:
    steps:
      - name: Plain step
"#;
    let found = [
        "by-id",
        "By \"job\" name",
        "By \"job\" name (a)",
        "plain",
        "It's a step",
        "Post It's a step",
        "After a bare dash",
        "Plain step",
        "Run actions/checkout@v4",
        "Set up job",
    ];
    for name in found {
        let n = checked(&[(name, "draft")], &workflows(ios, STORE));
        assert!(n.refused.is_empty() && n.unread.is_empty(), "{name}: {n:?}");
    }
    for name in ["not a step", "nested", "other", "plain (a)", "matrix"] {
        let n = checked(&[(name, "draft")], &workflows(ios, STORE));
        assert_eq!(n.refused, [name], "{n:?}");
    }
}

#[test]
fn a_name_with_an_expression_or_a_reusable_caller_is_not_reported() {
    let ios = "jobs:\n  build:\n    name: Build ${{ matrix.os }} (${{ matrix.arch }})\n    steps:\n      - name: ${{ inputs.verb }} the draft\n  sign:\n    name: Sign all\n    uses: ./.github/workflows/sign.yml\n";
    let mut files = workflows(ios, STORE);
    files.push((
        "sign.yml".into(),
        "on: workflow_call\njobs:\n  inner:\n    steps:\n      - name: Notarize\n".into(),
    ));
    let names = [
        "Build mac (arm64)",
        "Attach the draft",
        "Sign all / inner",
        "sign / anything",
        "Notarize",
    ];
    for name in names {
        let n = checked(&[(name, "draft")], &files);
        assert!(n.refused.is_empty() && n.unread.is_empty(), "{name}: {n:?}");
    }
    for name in ["Build mac", "Publish", "Other / inner"] {
        let n = checked(&[(name, "draft")], &files);
        assert_eq!(n.refused, [name], "{n:?}");
    }
    // A workflow of another repository may hold the name: nothing is refused.
    let remote = "jobs:\n  sign:\n    uses: o/shared/.github/workflows/sign.yml@v1\n";
    let n = checked(&[("Publish", "draft")], &workflows(remote, STORE));
    assert!(n.refused.is_empty() && n.unread.len() == 1, "{n:?}");
}

#[test]
fn a_green_run_without_the_draft_job_is_told_apart_from_a_failed_one() {
    // The job mapped to the draft ran and failed: it was seen.
    let t = provider("red_before_upload.json", false);
    assert_eq!(t.p.draft_unseen(&run_at(0)).unwrap(), None);
    let mut t = provider("green.json", false);
    assert_eq!(t.p.draft_unseen(&run_at(0)).unwrap(), None);
    t.p.train.steps = vec![("Publish Release (draft)".into(), "draft".into())];
    let u = t.p.draft_unseen(&run_at(0)).unwrap().unwrap();
    assert_eq!(u.mapped, ["Publish Release (draft)"]);
    assert_eq!(u.jobs, ["ios.yml / build", "store.yml / store"]);
}

#[test]
fn an_asset_goes_only_into_a_draft() {
    let releases = |draft: bool| {
        serde_json::json!([{
            "method": "GET", "url": "/releases?per_page=100&page=1",
            "response": {"status": 200, "body": [{
                "id": 9, "tag_name": "v1.0-1", "draft": draft,
                "upload_url": "https://uploads.github.com/repos/o/r/releases/9/assets{?name,label}",
                "assets": [{"id": 4, "name": "App 1.dmg"}],
            }]},
        }, {
            "method": "DELETE", "url": "/releases/assets/4",
            "response": {"status": 204},
        }, {
            "method": "POST", "url": "uploads.github.com",
            "response": {"status": 201, "body": {}},
        }])
        .to_string()
    };
    let d = tempfile::tempdir().unwrap();
    let file = d.path().join("app");
    std::fs::write(&file, b"bytes").unwrap();

    let published = provider_of(&releases(false), false);
    let e = published
        .p
        .upload_asset("v1.0-1", "App 1.dmg", &file)
        .unwrap_err();
    assert_eq!(e.kind, ErrorKind::Invalid);
    assert_eq!(published.http.requests().len(), 1);

    let draft = provider_of(&releases(true), false);
    draft.p.upload_asset("v1.0-1", "App 1.dmg", &file).unwrap();
    let asked: Vec<String> = draft
        .http
        .requests()
        .iter()
        .skip(1)
        .map(|r| format!("{} {}", r.method, r.url))
        .collect();
    assert_eq!(
        asked,
        [
            "DELETE https://api.github.com/repos/o/r/releases/assets/4",
            "POST https://uploads.github.com/repos/o/r/releases/9/assets?name=App%201.dmg",
        ]
    );
}

/// What the runner asks before it builds a dropped job itself (task 4335).
#[test]
fn passed_and_skipped_jobs_and_what_any_attempt_ran_are_read() {
    let t = provider_of(&beside_a_failure(true), false);
    let ends = t.p.job_ends(&run_at(0)).unwrap().unwrap();
    assert_eq!(ends.passed, ["macOS App Store"]);
    let ran = |job: &str| t.p.ran_before(&run_at(0), job).unwrap().unwrap();
    assert_eq!(ran("macOS App Store"), Ran::Upload);
    assert_eq!(ran("Lint"), Ran::Steps);
    assert_eq!(ran("iOS App"), Ran::Nothing);
    let all = t.http.requests();
    assert!(all.iter().any(|q| q.url.contains("jobs?filter=all")));

    let t = provider("runnerless.json", false);
    let ends = t.p.job_ends(&run_at(0)).unwrap().unwrap();
    assert_eq!(ends.skipped, [("Upload assets".to_string(), 1)]);
}
