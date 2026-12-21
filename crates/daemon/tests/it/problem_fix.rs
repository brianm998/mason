// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 3292 (decision 3133): a strong-tier diagnosis of a red project problem, the Fix route, and
//! the three ways to carry out a code change (`tasks`, `deep`, `strong`). The fake agent plays the
//! sessions; the routes are called over the real router. Nothing here asserts a duration.

#![cfg(unix)]

use crate::support;
use mason_core::*;
use mason_daemon::diagcause;
use mason_daemon::diagproblem;
use mason_daemon::releases::accounting::{ProjectSnap, Snap};
use mason_daemon::releases::commands::Kit;
use mason_daemon::releases::githost::Judge;
use mason_daemon::Daemon;
use mason_releases::release_run::Ci;
use mason_releases::Train;
use serde_json::{json, Value};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use support::release_fake::FakeRelease;
use support::*;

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

/// No CI at all.
struct NoCi;

impl mason_daemon::ci_watch::Source for NoCi {
    fn runs(
        &self,
        _branch: &str,
    ) -> Result<Vec<mason_adapters::github::ActionsRun>, String> {
        Ok(vec![])
    }
    fn jobs(&self, _run: u64) -> Result<Vec<mason_adapters::github::ActionsJob>, String> {
        Ok(vec![])
    }
    fn log_tail(&self, _job: u64) -> Option<String> {
        None
    }
}

struct R {
    #[allow(dead_code)]
    s: Scratch,
    d: Arc<Daemon>,
    rec: tempfile::TempDir,
    key: String,
}

fn part(title: &str, file: &str) -> Value {
    json!({"title": title, "plan": format!("change {file} so the build passes"),
           "files": [file], "tests": ["a_test"]})
}

/// The card a problem session submits: a fix in `parts`, a rebuild, a dismissal and a ticket.
fn card(parts: Vec<Value>) -> Value {
    json!({
        "summary": "1. The build is red.\n2. Fix it, build again, or leave it.",
        "quote": "failure class: build-red",
        "cause": "code_defect",
        "evidence_lines": ["build failed"],
        "options": [
            {"label": "Fix the code", "recommended": true, "action": "fix",
             "route_hint": "deep", "route_why": "it is small", "parts": parts},
            {"label": "Build again", "recommended": false, "action": "rebuild_release"},
            {"label": "File the ticket", "recommended": false, "action": "file_task",
             "project": "scratch", "title": "Fix the red build",
             "body": "The release build is red; make it green."},
            {"label": "Leave it", "recommended": false, "action": "dismiss", "reason": "known"}]
    })
}

fn reject_pushes(s: &Scratch) {
    let hook = s.origin.join("hooks/pre-receive");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    std::fs::write(&hook, "#!/bin/sh\necho 'rejected by the hook' >&2\nexit 1\n").unwrap();
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// A turn that waits for `go` in `rec`, then submits `args`.
fn gated(rec: &Path, args: Value) -> Value {
    json!([
        {"sh": format!("while [ ! -f {}/go ] && kill -0 {owner} 2>/dev/null; do sleep 0.1; done", rec.display(), owner = std::process::id())},
        {"call": {"tool": "submit_diagnosis", "args": args}}
    ])
}

fn rig(turn: impl FnOnce(&Path) -> Value, failing: bool) -> R {
    // A failing world lets the scheduler claim; the others place their tasks themselves.
    let rec = tempfile::tempdir().unwrap();
    let mut script = happy_script();
    script["steps"]["diagnose"] = json!([turn(rec.path())]);
    let s = Scratch::new("test -f hello.txt", script);
    s.write_project(
        "scratch",
        "test -f hello.txt",
        "auto_retry = true\ndiagnose = false\n",
    );
    if failing {
        reject_pushes(&s);
    }
    let d = s.start_with(|c| {
        c.owner_names = vec!["brian".into()];
        c.auto_retry_delays = vec![Duration::ZERO, Duration::ZERO];
        c.auto_retry_tick = Duration::from_secs(3600);
    });
    diagcause::set_source(&d, Arc::new(NoCi));
    if !failing {
        mason_daemon::attention::pause(&d, "", "claims", "test", 3600).unwrap();
    }
    // A failed release build, the problem the sessions look at.
    let pid = d.project_id_by_name("scratch").unwrap();
    for kind in [
        EventKind::ReleaseBuildCreated {
            project: pid,
            train: "scratch".into(),
            build: 1,
            version: "0.1.0".into(),
            tag: "v0.1.0-1".into(),
            base_sha: "abc".into(),
            trigger: "owner".into(),
            previous_build: None,
            last_public: None,
            landed: 0,
            incoming: 0,
            log_path: String::new(),
        },
        EventKind::ReleaseOutcomeRecorded {
            project: pid,
            train: "scratch".into(),
            build: 1,
            outcome: ReleaseOutcome::FailedBeforeUpload,
            errors: vec!["build failed".into()],
        },
    ] {
        d.emit(kind).unwrap();
    }
    let mut snap = ProjectSnap::default();
    snap.trains.insert("scratch".into(), Snap::default());
    d.release_accounts().put("scratch", snap);
    let key = diagproblem::current(&d, "scratch")
        .into_iter()
        .find(|p| p.kind == "release_failed")
        .expect("the failed build is a problem")
        .key;
    R { s, d, rec, key }
}

fn call(d: &Arc<Daemon>, method: &str, path: &str, body: Value) -> (u16, Value) {
    let d = d.clone();
    let (method, path) = (method.to_string(), path.to_string());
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
                .header("x-mason-as", "brian")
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

impl R {
    fn fix(&self) -> (u16, Value) {
        call(
            &self.d,
            "POST",
            &format!("/projects/scratch/problems/{}/diagnose", self.key),
            json!({}),
        )
    }
    fn card(&self) -> mason_store::DiagnosisRow {
        std::fs::write(self.rec.path().join("go"), "").unwrap();
        wait_for("the problem's card", 180, || {
            diagproblem::pending_row(&self.d, &self.key).is_some()
        });
        diagproblem::pending_row(&self.d, &self.key).unwrap()
    }
    fn answer(&self, option: &str, route: &str) -> (u16, Value) {
        call(
            &self.d,
            "POST",
            &format!("/projects/scratch/problems/{}/answer", self.key),
            json!({"option": option, "route": route, "context": "mind the tests"}),
        )
    }
    /// The tasks filed after the first `before` (task numbers start at 0).
    fn filed_since(&self, before: usize) -> Vec<Task> {
        let mut v: Vec<Task> = self.d.world().unwrap().tasks.values().cloned().collect();
        v.sort_by_key(|t| t.id.0);
        v.split_off(before.min(v.len()))
    }
    fn top(&self) -> usize {
        self.d.world().unwrap().tasks.len()
    }
    fn overrides(&self, t: &Task) -> Vec<(String, String)> {
        self.d.store.task_overrides(t.id.0).unwrap()
    }
    fn fix_state(&self) -> String {
        diagproblem::current(&self.d, "scratch")
            .into_iter()
            .find(|p| p.key == self.key)
            .map(|p| p.fix_state)
            .unwrap_or_default()
    }
}

fn model_of(o: &[(String, String)]) -> Option<String> {
    o.iter()
        .find(|(k, _)| k == "step.develop.model")
        .map(|(_, v)| v.clone())
}

#[test]
fn fix_route_starts_and_then_answers_409_while_running() {
    let r = rig(|rec| gated(rec, card(vec![part("a", "x.rs")])), false);
    assert_eq!(r.fix_state(), "none", "nobody is on it yet");
    let (st, body) = r.fix();
    assert_eq!(st, 200, "{body}");
    let id = body["diagnosis"].as_u64().expect("the diagnosis id");
    assert_eq!(r.fix_state(), "diagnosing");
    let (st, body) = r.fix();
    assert_eq!(st, 409, "{body}");
    assert_eq!(body["running"].as_u64(), Some(id), "{body}");
    // An unknown key is not a problem.
    let (st, _) = call(
        &r.d,
        "POST",
        "/projects/scratch/problems/release:scratch:999/diagnose",
        json!({}),
    );
    assert_eq!(st, 404);
    // The session ends in a card; the problem reads ready, and its row is a problem row.
    let row = r.card();
    assert_eq!(row.id, id);
    assert_eq!(row.task, 0);
    let a: Value = serde_json::from_str(&row.args).unwrap();
    assert_eq!((a["kind"].as_str(), a["key"].as_str()), (Some("problem"), Some(r.key.as_str())));
    assert_eq!(r.fix_state(), "ready");
    // Starting and answering are logged with the key.
    let log = r.d.store.interventions(0).unwrap();
    assert!(
        log.iter().any(|i| i.kind == "problem_diagnosis_started" && i.detail.contains(&r.key)),
        "{log:?}"
    );
}

#[test]
fn rebuild_release_option_starts_one_build() {
    let r = rig(|rec| gated(rec, card(vec![part("a", "x.rs")])), false);
    r.s.push_files(
        &[
            (".mason/release.toml", TRAIN),
            ("VERSION", "0.1.0\n"),
            ("BUILD", "0\n"),
        ],
        "release setup",
    );
    // The base is the origin's, as the runner needs.
    sh(&r.s.repo, &["fetch", "-q", "origin"]);
    sh(&r.s.repo, &["update-ref", "refs/heads/main", "origin/main"]);
    sh(&r.s.repo, &["reset", "-q", "--hard", "HEAD"]);
    r.d.release_cmds.set_kit(Some(Kit {
        provider: Arc::new(FakeRelease::new()),
        judge: Arc::new(Green),
        poll: Duration::from_millis(5),
    }));
    assert_eq!(r.fix().0, 200);
    r.card();
    let builds = |d: &Arc<Daemon>| d.world().unwrap().releases.len();
    let before = builds(&r.d);
    let (st, body) = r.answer("2", "");
    assert_eq!(st, 200, "{body}");
    assert!(body["said"].as_str().unwrap().contains("a new build was started"), "{body}");
    assert_eq!(builds(&r.d), before + 1, "one build, not more");
    // The card is answered: nothing waits for it any more.
    assert!(diagproblem::pending_row(&r.d, &r.key).is_none());
}

#[test]
fn file_task_option_files_an_explored_task_and_the_problem_reads_fixing() {
    let r = rig(|rec| gated(rec, card(vec![part("a", "x.rs")])), false);
    assert_eq!(r.fix().0, 200);
    r.card();
    let top = r.top();
    let (st, body) = r.answer("3", "");
    assert_eq!(st, 200, "{body}");
    let filed = r.filed_since(top);
    assert_eq!(filed.len(), 1, "{filed:?}");
    assert!(filed[0].explored);
    assert_eq!(filed[0].title, "Fix the red build");
    assert_eq!(filed[0].priority, Priority::Normal);
    assert_eq!(r.fix_state(), "fixing");
    let log = r.d.store.interventions(0).unwrap();
    assert!(log.iter().any(|i| i.kind == "problem_answered" && i.detail.contains(&r.key)));
}

#[test]
fn route_tasks_files_queued_explored_tasks() {
    let parts = vec![
        part("first", "x.rs"),
        json!({"title": "second", "plan": "then this", "files": ["y.rs"],
               "tests": ["b_test"], "after": [0]}),
    ];
    let r = rig(|rec| gated(rec, card(parts)), false);
    assert_eq!(r.fix().0, 200);
    r.card();
    let top = r.top();
    // A fix needs a route.
    let (st, _) = r.answer("1", "");
    assert_eq!(st, 400);
    let (st, body) = r.answer("1", "tasks");
    assert_eq!(st, 200, "{body}");
    let filed = r.filed_since(top);
    assert_eq!(filed.len(), 2, "{filed:?}");
    for t in &filed {
        assert!(t.explored, "{t:?}");
        assert_eq!(t.priority, Priority::Normal);
        assert_eq!(t.state, State::Queued, "claims are paused: it waits in the queue");
        assert!(model_of(&r.overrides(t)).is_none(), "no tier override on the queue route");
        assert!(t.body.contains("mind the tests"), "{}", t.body);
    }
    assert!(filed[0].body.contains("change x.rs"));
    assert!(filed[1].blockers.contains(&filed[0].id), "the second part waits for the first");
    assert_eq!(r.fix_state(), "fixing");
}

#[test]
fn route_deep_starts_develop_at_once_at_the_deep_tier_and_then_tests() {
    let r = rig(|rec| gated(rec, card(vec![part("a", "x.rs")])), false);
    assert_eq!(r.fix().0, 200);
    r.card();
    let top = r.top();
    let (st, body) = r.answer("1", "deep");
    assert_eq!(st, 200, "{body}");
    let filed = r.filed_since(top);
    assert_eq!(filed.len(), 1);
    let t = filed[0].id;
    // The deep tier's model, resolved through the provider's mapping.
    let want = diagproblem::route_models(&r.d, "scratch");
    assert!(want["deep"].as_str().is_some(), "{want}");
    let model = model_of(&r.overrides(&filed[0])).expect("a model for the develop step");
    assert!(want["deep"].as_str().unwrap().starts_with(&model), "{want} {model}");
    // Claims are paused, yet develop starts at once, and the task goes on after it.
    wait_for("develop ran", 180, || steps_run(&r.d, t).contains(&"develop".to_string()));
    wait_for("landing, as for any task", 240, || {
        matches!(task_of(&r.d, t).state, State::Landing | State::Landed)
    });
}

#[test]
fn route_strong_uses_the_strong_tier() {
    let r = rig(|rec| gated(rec, card(vec![part("a", "x.rs")])), false);
    assert_eq!(r.fix().0, 200);
    r.card();
    let top = r.top();
    let (st, body) = r.answer("1", "strong");
    assert_eq!(st, 200, "{body}");
    let filed = r.filed_since(top);
    let model = model_of(&r.overrides(&filed[0])).expect("a model for the develop step");
    let want = diagproblem::route_models(&r.d, "scratch");
    assert!(want["strong"].as_str().unwrap().starts_with(&model), "{want} {model}");
    assert_ne!(want["strong"], want["deep"], "two tiers, two entries");
}

#[test]
fn route_deep_runs_at_most_fix_parallel_parts() {
    let parts = vec![part("a", "a.rs"), part("b", "b.rs"), part("c", "c.rs")];
    let r = rig(|rec| gated(rec, card(parts)), false);
    assert_eq!(r.fix().0, 200);
    r.card();
    let top = r.top();
    let (st, body) = r.answer("1", "deep");
    assert_eq!(st, 200, "{body}");
    let filed = r.filed_since(top);
    assert_eq!(filed.len(), 3);
    let (_, parallel) = diagproblem::limits(&r.d);
    assert_eq!(parallel, 2);
    // The first two parts start now; the third waits behind them.
    assert!(filed[0].blockers.is_empty() && filed[1].blockers.is_empty());
    assert!(filed[2].blockers.contains(&filed[0].id) && filed[2].blockers.contains(&filed[1].id));
    wait_for("two started", 180, || {
        filed[..2].iter().all(|t| task_of(&r.d, t.id).state != State::Queued)
    });
    assert_eq!(task_of(&r.d, filed[2].id).state, State::Queued, "claims are paused");
}

/// A task that failed, with six diagnoses already.
fn failed(r: &R) -> TaskId {
    let t = file_task(&r.d, "Rejected");
    wait_for("the failure", 180, || task_of(&r.d, t).state == State::Failed);
    t
}

#[test]
fn owner_fix_on_a_failed_task_past_its_budget_starts_once() {
    let r = rig(|_| json!([{"sh": "true"}]), true);
    let t = failed(&r);
    let at = task_of(&r.d, t).state_entered_at.0;
    for _ in 0..mason_daemon::diagnose::MAX_PER_TASK {
        r.d.store.add_diagnosis(t.0, "none", "{}", "none", 1, 1).unwrap();
    }
    assert!(mason_daemon::diagnose::start(&r.d, t, StepRunId(0), true).is_err(), "the budget is spent");
    let path = format!("/projects/scratch/problems/task:{}:{at}/diagnose", t.0);
    let (st, body) = call(&r.d, "POST", &path, json!({}));
    assert_eq!(st, 200, "{body}");
    // Once for this failure: asking again is refused, while it runs and after it ended.
    let (st, _) = call(&r.d, "POST", &path, json!({}));
    assert_eq!(st, 409);
    wait_for("the session's row", 180, || {
        r.d.store.diagnoses(Some(t.0)).unwrap().len() > mason_daemon::diagnose::MAX_PER_TASK
    });
    let (st, _) = call(&r.d, "POST", &path, json!({}));
    assert_eq!(st, 409);
}

#[test]
fn failed_task_route_strong_is_a_repair_at_that_tier() {
    let r = rig(|_| json!([{"sh": "true"}]), true);
    let t = failed(&r);
    let k = task_of(&r.d, t);
    let args = json!({"summary": "put it right", "cause": "code_defect",
        "options": [
            {"label": "Repair it", "recommended": true, "action": "repair",
             "summary": "remove the rejected change"},
            {"label": "Cancel", "recommended": false, "action": "cancel"}]});
    let card = mason_daemon::diagnose::build_card(1, t.0, &args).map(|c| c.to_string());
    r.d.store
        .add_diagnosis_with_card(
            t.0,
            "repair",
            &args.to_string(),
            "pending",
            (mason_daemon::daemon::now_ms(), k.state_entered_at.0),
            move |_| card,
        )
        .unwrap();
    let key = format!("task:{}:{}", t.0, k.state_entered_at.0);
    let (st, body) = call(
        &r.d,
        "POST",
        &format!("/projects/scratch/problems/{key}/answer"),
        json!({"option": "1", "route": "strong"}),
    );
    assert_eq!(st, 200, "{body}");
    assert!(body["said"].as_str().unwrap().contains("strong tier"), "{body}");
    let log = r.d.store.interventions(0).unwrap();
    assert!(
        log.iter().any(|i| i.kind == "problem_answered" && i.detail.contains("repair at the strong tier")),
        "{log:?}"
    );
}
