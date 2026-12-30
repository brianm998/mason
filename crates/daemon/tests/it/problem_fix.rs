// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 3292 (decision 3133): a strong-tier diagnosis of a red project problem, the Fix route, and
//! the three ways to carry out a code change (`tasks`, `deep`, `strong`). The fake agent plays the
//! sessions; the routes are called over the real router. Nothing here asserts a duration.

#![cfg(unix)]

use crate::support;
use mason_core::*;
use mason_daemon::diagcause;
use mason_daemon::diagfollow;
use mason_daemon::diagproblem;
use mason_daemon::incident;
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
    fn runs(&self, _branch: &str) -> Result<Vec<mason_adapters::github::ActionsRun>, String> {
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
    std::fs::write(
        &hook,
        "#!/bin/sh\necho 'rejected by the hook' >&2\nexit 1\n",
    )
    .unwrap();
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
    rig_with(turn, failing, Setup::default())
}

/// What a test adds to the usual world.
#[derive(Default)]
struct Setup<'a> {
    /// Lines of the project file; `diagnose = false` unless they say otherwise.
    project: &'a str,
    /// Files the base holds from the start.
    files: &'a [(&'a str, &'a str)],
    /// The develop session's turn, instead of the happy one.
    develop: Option<Value>,
}

fn rig_with(turn: impl FnOnce(&Path) -> Value, failing: bool, setup: Setup) -> R {
    // A failing world lets the scheduler claim; the others place their tasks themselves.
    let rec = tempfile::tempdir().unwrap();
    let mut script = happy_script();
    script["steps"]["diagnose"] = json!([turn(rec.path())]);
    if let Some(turn) = setup.develop {
        script["steps"]["develop"] = json!([turn]);
    }
    let s = Scratch::new("test -f hello.txt", script);
    let diagnose = if setup.project.contains("diagnose =") {
        ""
    } else {
        "diagnose = false\n"
    };
    s.write_project(
        "scratch",
        "test -f hello.txt",
        &format!("auto_retry = true\n{diagnose}{}", setup.project),
    );
    if !setup.files.is_empty() {
        s.push_files(setup.files, "project setup");
        sh(&s.repo, &["fetch", "-q", "origin"]);
    }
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
    assert_eq!(
        (a["kind"].as_str(), a["key"].as_str()),
        (Some("problem"), Some(r.key.as_str()))
    );
    assert_eq!(r.fix_state(), "ready");
    // Starting and answering are logged with the key.
    let log = r.d.store.interventions(0).unwrap();
    assert!(
        log.iter()
            .any(|i| i.kind == "problem_diagnosis_started" && i.detail.contains(&r.key)),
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
    assert!(
        body["said"]
            .as_str()
            .unwrap()
            .contains("a new build was started"),
        "{body}"
    );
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
    assert!(log
        .iter()
        .any(|i| i.kind == "problem_answered" && i.detail.contains(&r.key)));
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
        assert_eq!(
            t.state,
            State::Queued,
            "claims are paused: it waits in the queue"
        );
        assert!(
            model_of(&r.overrides(t)).is_none(),
            "no tier override on the queue route"
        );
        assert!(t.body.contains("mind the tests"), "{}", t.body);
    }
    assert!(filed[0].body.contains("change x.rs"));
    assert!(
        filed[1].blockers.contains(&filed[0].id),
        "the second part waits for the first"
    );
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
    assert!(
        want["deep"].as_str().unwrap().starts_with(&model),
        "{want} {model}"
    );
    // Claims are paused, yet develop starts at once, and the task goes on after it.
    wait_for("develop ran", 180, || {
        steps_run(&r.d, t).contains(&"develop".to_string())
    });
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
    assert!(
        want["strong"].as_str().unwrap().starts_with(&model),
        "{want} {model}"
    );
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
        filed[..2]
            .iter()
            .all(|t| task_of(&r.d, t.id).state != State::Queued)
    });
    assert_eq!(
        task_of(&r.d, filed[2].id).state,
        State::Queued,
        "claims are paused"
    );
}

/// A task that failed, with six diagnoses already.
fn failed(r: &R) -> TaskId {
    let t = file_task(&r.d, "Rejected");
    wait_for("the failure", 180, || {
        task_of(&r.d, t).state == State::Failed
    });
    t
}

#[test]
fn owner_fix_on_a_failed_task_past_its_budget_starts_once() {
    let r = rig(|_| json!([{"sh": "true"}]), true);
    let t = failed(&r);
    let at = task_of(&r.d, t).state_entered_at.0;
    for _ in 0..mason_daemon::diagnose::MAX_PER_TASK {
        r.d.store
            .add_diagnosis(t.0, "none", "{}", "none", 1, 1)
            .unwrap();
    }
    assert!(
        mason_daemon::diagnose::start(&r.d, t, StepRunId(0), true).is_err(),
        "the budget is spent"
    );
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
    assert!(
        body["said"].as_str().unwrap().contains("strong tier"),
        "{body}"
    );
    let log = r.d.store.interventions(0).unwrap();
    assert!(
        log.iter().any(|i| i.kind == "problem_answered" && i.detail.contains("repair at the strong tier")),
        "{log:?}"
    );
}

// ---- task 3815: a red base's recommendation is applied without asking -------------------------

/// The CI freeze's words: they make the red base's key and name the red workflow.
const RED: &str = "cargo-workspace/test red on main";

/// A CI whose base runs are fixed, remembering what was run again.
struct Runs {
    runs: Vec<mason_adapters::github::ActionsRun>,
    reran: Arc<std::sync::Mutex<Vec<u64>>>,
}

impl mason_daemon::ci_watch::Source for Runs {
    fn runs(&self, _branch: &str) -> Result<Vec<mason_adapters::github::ActionsRun>, String> {
        Ok(self.runs.clone())
    }
    fn jobs(&self, _run: u64) -> Result<Vec<mason_adapters::github::ActionsJob>, String> {
        Ok(vec![])
    }
    fn log_tail(&self, _job: u64) -> Option<String> {
        None
    }
    fn rerun_failed(&self, run: u64) -> Result<(), String> {
        self.reran.lock().unwrap().push(run);
        Ok(())
    }
}

/// Freeze the base for its own CI and give the problem's key.
fn red_base(r: &R, reason: &str) -> String {
    r.d.store
        .set_ci_freeze("scratch", reason, None, 1000)
        .unwrap();
    diagproblem::current(&r.d, "scratch")
        .into_iter()
        .find(|p| p.kind == "red_base")
        .expect("the red base is a problem")
        .key
}

/// A card's arguments with one recommended option (and one the owner could pick).
fn answer_with(first: Value) -> Value {
    let mut first = first;
    first["label"] = json!("Do it");
    first["recommended"] = json!(true);
    json!({
        "summary": "1. The base is red.",
        "quote": "The red base branch",
        "cause": "code_defect",
        "evidence_lines": ["the base is red"],
        "options": [first,
            {"label": "Leave it", "recommended": false, "action": "dismiss", "reason": "known"}]
    })
}

fn fix_of(plan: &str, file: &str) -> Value {
    json!({"action": "fix", "route_hint": "deep", "route_why": "small",
           "parts": [{"title": "Fix the base", "plan": plan, "files": [file], "tests": ["a_test"]}]})
}

/// A card that waits, as one stored before anything looked at it.
fn waiting(r: &R, key: &str, first: Value) -> u64 {
    let mut a = answer_with(first);
    a["kind"] = json!("problem");
    a["key"] = json!(key);
    a["project"] = json!("scratch");
    a["tasks"] = json!([]);
    r.d.store
        .add_diagnosis(
            0,
            "problem",
            &a.to_string(),
            "pending",
            mason_daemon::daemon::now_ms(),
            0,
        )
        .unwrap()
}

fn row_of(r: &R, id: u64) -> (String, Value) {
    let row =
        r.d.store
            .diagnoses(Some(0))
            .unwrap()
            .into_iter()
            .find(|x| x.id == id)
            .unwrap();
    (row.status, serde_json::from_str(&row.args).unwrap())
}

#[test]
fn a_recommended_fix_of_a_red_base_is_filed_urgent_without_the_owner() {
    let r = rig(
        |rec| {
            gated(
                rec,
                answer_with(fix_of("change x.rs so the build passes", "x.rs")),
            )
        },
        false,
    );
    let key = red_base(&r, RED);
    let top = r.top();
    let id = diagproblem::start(&r.d, &key, false).unwrap();
    std::fs::write(r.rec.path().join("go"), "").unwrap();
    wait_for("the fix applied", 180, || row_of(&r, id).0 == "applied");
    let filed = r.filed_since(top);
    assert_eq!(filed.len(), 1, "{filed:?}");
    assert!(filed[0].explored);
    assert_eq!(filed[0].priority, Priority::Urgent);
    assert_eq!(filed[0].trust, TrustSource::OwnerAgent);
    assert!(
        filed[0].body.contains("mason-red-fix:"),
        "the gate is red: {}",
        filed[0].body
    );
    assert!(
        model_of(&r.overrides(&filed[0])).is_none(),
        "the tasks route, never a tier"
    );
    let a = row_of(&r, id).1;
    assert_eq!(a["answered"]["by"], "mason", "{a}");
    assert_eq!(a["answered"]["option"], "Do it", "{a}");
    assert!(a["answered"]["at"].as_u64().is_some(), "{a}");
    let log = r.d.store.interventions(0).unwrap();
    assert!(
        log.iter()
            .any(|i| i.kind == "problem_answered" && i.who == "daemon" && i.detail.contains(&key)),
        "{log:?}"
    );
}

#[test]
fn a_recommended_rerun_reruns_the_run_the_problem_names_once() {
    let r = rig(|_| json!([{"sh": "true"}]), false);
    let run = |id: u64, workflow: &str, at: u64| mason_adapters::github::ActionsRun {
        id,
        workflow: workflow.into(),
        sha: "0123456789".into(),
        url: String::new(),
        created_ms: at,
        conclusion: Some("failure".into()),
        event: "push".into(),
    };
    let reran = Arc::new(std::sync::Mutex::new(Vec::new()));
    diagcause::set_source(
        &r.d,
        Arc::new(Runs {
            // Run 9 is newer but of a workflow the problem does not name; run 5 was replaced.
            runs: vec![
                run(9, "lint", 30),
                run(7, "cargo-workspace", 20),
                run(5, "cargo-workspace", 10),
            ],
            reran: reran.clone(),
        }),
    );
    let key = red_base(&r, RED);
    let first = waiting(&r, &key, json!({"action": "rerun_ci"}));
    diagproblem::pass(&r.d);
    assert_eq!(row_of(&r, first).0, "applied", "{}", row_of(&r, first).1);
    assert_eq!(*reran.lock().unwrap(), vec![7]);
    // The same problem again: it was rerun once.
    let again = waiting(&r, &key, json!({"action": "rerun_ci"}));
    diagproblem::pass(&r.d);
    assert_eq!(row_of(&r, again).0, "applied");
    assert_eq!(*reran.lock().unwrap(), vec![7]);
    // A problem whose run has been replaced: nothing is done, and it says so.
    let key = red_base(&r, "cargo-workspace/other red on main");
    let old = waiting(&r, &key, json!({"action": "rerun_ci"}));
    let mut a = row_of(&r, old).1;
    a["run"] = json!(5);
    r.d.store.set_diagnosis_args(old, &a.to_string()).unwrap();
    diagproblem::pass(&r.d);
    assert_eq!(*reran.lock().unwrap(), vec![7]);
    let log = r.d.store.interventions(0).unwrap();
    assert!(
        log.iter().any(|i| i.detail.contains("rerun or replaced")),
        "{log:?}"
    );
}

#[test]
fn a_fix_naming_a_protected_path_waits_for_the_owner() {
    // This fixture has no [self] section. The review exception must never be implicit.
    let r = rig(|_| json!([{"sh": "true"}]), false);
    assert!(r
        .d
        .project(r.d.project_id_by_name("scratch").unwrap())
        .unwrap()
        .self_cfg
        .is_none());
    let key = red_base(&r, RED);
    let top = r.top();
    let ids = [
        waiting(
            &r,
            &key,
            fix_of("change it", "crates/daemon/src/protect.rs"),
        ),
        waiting(
            &r,
            &key,
            fix_of("edit .mason/landing.toml so it passes", "x.rs"),
        ),
        waiting(&r, &key, fix_of("Raise the step timeout.", "x.rs")),
        waiting(&r, &key, json!({"action": "land_now"})),
        waiting(
            &r,
            &key,
            json!({"action": "file_task", "project": "elsewhere",
                                  "title": "Fix it", "body": "Make it green."}),
        ),
    ];
    diagproblem::pass(&r.d);
    for id in ids {
        let (status, a) = row_of(&r, id);
        assert_eq!(status, "pending", "{a}");
        assert!(a["auto"]["left"].is_string(), "{a}");
    }
    assert!(r.filed_since(top).is_empty());
}

#[test]
fn a_release_problem_is_never_applied_by_itself() {
    let r = rig(|_| json!([{"sh": "true"}]), false);
    let top = r.top();
    let id = waiting(&r, &r.key, fix_of("change x.rs", "x.rs"));
    diagproblem::pass(&r.d);
    let (status, a) = row_of(&r, id);
    assert_eq!(status, "pending", "{a}");
    assert_eq!(a["auto"]["left"], "it is not a red base", "{a}");
    assert!(r.filed_since(top).is_empty());
}

#[test]
fn wait_for_an_open_task_reads_fixing() {
    let r = rig(|_| json!([{"sh": "true"}]), false);
    let t = file_task(&r.d, "The fix");
    let key = red_base(&r, RED);
    let id = waiting(&r, &key, json!({"action": "wait_for", "task": t.0}));
    diagproblem::pass(&r.d);
    let (status, a) = row_of(&r, id);
    assert_eq!(status, "applied", "{a}");
    assert_eq!(a["fixed"], json!([t.0]), "{a}");
    let p = diagproblem::current(&r.d, "scratch")
        .into_iter()
        .find(|p| p.key == key)
        .unwrap();
    assert_eq!((p.fix_state.as_str(), p.fix_task), ("fixing", t.0));
}

#[test]
fn an_open_fix_stops_a_second_one_after_a_landing() {
    let r = rig(|_| json!([{"sh": "true"}]), false);
    let key = red_base(&r, RED);
    let top = r.top();
    waiting(&r, &key, fix_of("change x.rs", "x.rs"));
    diagproblem::pass(&r.d);
    assert_eq!(r.filed_since(top).len(), 1);
    // A landing moved the key: the same red reads as a new problem.
    let next = red_base(&r, "cargo-workspace/test red on main again");
    assert_ne!(key, next);
    let refused = diagproblem::start(&r.d, &next, false).unwrap_err();
    assert!(refused.why.contains("fixing the red base"), "{refused:?}");
    let second = waiting(&r, &next, fix_of("change y.rs", "y.rs"));
    diagproblem::pass(&r.d);
    assert_eq!(row_of(&r, second).0, "pending", "{}", row_of(&r, second).1);
    assert_eq!(r.filed_since(top).len(), 1);
}

#[test]
fn a_waiting_card_whose_problem_is_gone_is_dismissed() {
    let r = rig(|_| json!([{"sh": "true"}]), false);
    red_base(&r, RED);
    let id = waiting(&r, "base:scratch:gone", fix_of("change x.rs", "x.rs"));
    // And a session that a restart lost.
    let lost =
        r.d.store
            .add_diagnosis(
                0,
                "problem",
                &json!({"kind": "problem", "key": "base:scratch:lost", "project": "scratch"})
                    .to_string(),
                "running",
                1,
                0,
            )
            .unwrap();
    let top = r.top();
    diagproblem::pass(&r.d);
    let (status, a) = row_of(&r, id);
    assert_eq!(status, "dismissed", "{a}");
    assert_eq!(a["reason"], "no longer a problem", "{a}");
    assert_eq!(row_of(&r, lost).0, "none");
    assert!(r.filed_since(top).is_empty());
}

#[test]
fn the_switch_leaves_every_card_to_the_owner() {
    let r = rig(|_| json!([{"sh": "true"}]), false);
    std::fs::write(
        r.d.cfg.config_dir.join("daemon.toml"),
        "[diagnose]\napply_base_fixes = false\n",
    )
    .unwrap();
    let key = red_base(&r, RED);
    let top = r.top();
    let ids = [
        waiting(&r, &key, fix_of("change x.rs", "x.rs")),
        waiting(&r, "base:scratch:gone", fix_of("change x.rs", "x.rs")),
    ];
    diagproblem::pass(&r.d);
    for id in ids {
        assert_eq!(row_of(&r, id).0, "pending");
    }
    assert!(r.filed_since(top).is_empty());
    assert_eq!(
        diagproblem::limits(&r.d),
        (6, 2),
        "the limits still read beside the switch"
    );
}

#[test]
fn open_session_on_a_problem_with_no_tasks_opens_a_writable_session_of_the_project() {
    let r = rig(|_| json!([{"sh": "true"}]), false);
    let answer = |option: Value| {
        call(
            &r.d,
            "POST",
            &format!("/projects/scratch/problems/{}/answer", r.key),
            json!({"option": option}),
        )
    };
    waiting(&r, &r.key, json!({"action": "land_now"}));
    let (status, body) = answer(json!("1"));
    assert_eq!(status, 409, "{body}");
    assert!(body.to_string().contains("land_now needs a task"), "{body}");

    let n = waiting(
        &r,
        &r.key,
        json!({"action": "open_session", "where": "base", "brief": "Look at the signing step"}),
    );
    // The monitors send the option's number.
    let (status, body) = answer(json!(1));
    assert_eq!(status, 200, "{body}");
    let id = body["session"].as_u64().expect("the session's id");
    let s = r.d.store.owner_session(id).unwrap().unwrap();
    assert_eq!((s.task, s.kind.as_str()), (None, "problem"));
    assert_eq!(s.access, "write");
    assert_eq!(s.project, r.d.project_id_by_name("scratch").map(|p| p.0));
    let msgs = r.d.store.owner_messages(id, 0).unwrap();
    assert!(
        msgs.iter()
            .any(|m| m.text.contains("Look at the signing step")),
        "{msgs:?}"
    );
    assert!(diagcause::diag_worktree(&r.d, n).join(".git").exists());
    assert_eq!(row_of(&r, n).0, "applied");
}

// ---- task 4322: under review MASON's own repair goes on; a dismissal is proved -----------------

const UNDER_REVIEW: &str = "[self]\nholds = \"review\"\n";

fn protected_fix() -> Value {
    fix_of("Raise the step timeout.", "crates/daemon/src/protect.rs")
}

#[test]
fn a_red_base_fix_in_a_protected_path_is_filed_under_review() {
    let setup = Setup {
        project: UNDER_REVIEW,
        ..Setup::default()
    };
    let r = rig_with(|_| json!([{"sh": "true"}]), false, setup);
    let key = red_base(&r, RED);
    let top = r.top();
    let other = waiting(
        &r,
        &key,
        json!({"action": "file_task", "project": "elsewhere",
        "title": "Fix it", "body": "Make it green."}),
    );
    let id = waiting(&r, &key, protected_fix());
    diagproblem::pass(&r.d);
    assert_eq!(row_of(&r, other).0, "pending");
    let (status, a) = row_of(&r, id);
    assert_eq!(status, "applied", "{a}");
    let filed = r.filed_since(top);
    assert_eq!(filed.len(), 1, "{filed:?}");
    assert!(
        filed[0].body.contains(diagproblem::NO_WEAKENING),
        "{}",
        filed[0].body
    );
}

#[test]
fn with_holds_owner_a_protected_fix_still_waits() {
    let setup = Setup {
        project: "[self]\nholds = \"owner\"\n",
        ..Setup::default()
    };
    let r = rig_with(|_| json!([{"sh": "true"}]), false, setup);
    let key = red_base(&r, RED);
    let top = r.top();
    let ids = [
        waiting(
            &r,
            &key,
            fix_of("change it", "crates/daemon/src/protect.rs"),
        ),
        waiting(&r, &key, fix_of("Raise the step timeout.", "x.rs")),
    ];
    diagproblem::pass(&r.d);
    for id in ids {
        let (status, a) = row_of(&r, id);
        assert_eq!(status, "pending", "{a}");
        assert!(a["auto"]["left"].is_string(), "{a}");
    }
    assert!(r.filed_since(top).is_empty());
}

const ASSERTS: &str = "#[test]\nfn pairs() {\n    assert_eq!(a, 1);\n}\n";
const WEAKEN: &str =
    "printf '#[test]\\nfn pairs() {\\n    assert!(true);\\n}\\n' > crates/engine/tests/a.rs \
     && git add -A && git -c user.name=t -c user.email=t@t commit -qm weaken";

#[test]
fn a_weakening_change_from_such_a_fix_is_still_refused() {
    let setup = Setup {
        project: UNDER_REVIEW,
        files: &[("crates/engine/tests/a.rs", ASSERTS)],
        develop: Some(json!([
            {"sh": TASK_SCRIPT_COMMIT},
            {"sh": WEAKEN},
            {"call": {"tool": "submit_change", "args": {"summary": "weakens", "head": "$HEAD"}}}
        ])),
    };
    let r = rig_with(|_| json!([{"sh": "true"}]), true, setup);
    mason_daemon::trustreview::script(
        &r.d.cfg.config_dir,
        Some(Box::new(|_| {
            Some(
                json!({"verdict": "object", "summary": "it drops an assertion",
                        "concerns": ["it loosens the test"], "recommendation": "reject it"}),
            )
        })),
    );
    let key = red_base(&r, RED);
    let top = r.top();
    waiting(&r, &key, protected_fix());
    diagproblem::pass(&r.d);
    let filed = r.filed_since(top);
    assert_eq!(filed.len(), 1, "{filed:?}");
    let t = filed[0].id;
    wait_for("the reviewer's objection", 180, || {
        mason_daemon::trustreview::recorded(&r.d, t.0).is_some_and(|x| x.verdict == "object")
    });
    assert!(r
        .d
        .store
        .hold(t.0)
        .unwrap()
        .is_none_or(|h| h.approved_by.is_none()));
    assert!(!matches!(
        task_of(&r.d, t).state,
        State::Landing | State::Landed
    ));
    mason_daemon::trustreview::script(&r.d.cfg.config_dir, Some(Box::new(|_| None)));
}

/// A suite that runs a test by name: `alpha` fails while `state.txt` says `bad`.
const SUITE: &str = r#"schema = 1
start = "develop"

[resource.compile]
count = 1

[resource.test-suite]
count = 1

[step.develop]
type = "agent"
category = "developing"
next = "test"

[step.test]
type = "test"
category = "testing"
uses = { compile = 1, test-suite = 1 }
suites = ["only"]
on_red = "develop"
max_rounds = 2
next = "land"

[suite.only]
command = "sh checks.sh"
parser = "tap"
min_tests = 1
level = "unit"

[binding.unit]
when = ["development", "test_step"]

[step.land]
type = "landing"
category = "landing"
"#;

const CHECKS: &str = r#"#!/bin/sh
if [ "$(cat state.txt)" = bad ]; then echo "test alpha ... FAILED <0.054s>"; exit 1; fi
echo "test alpha ... ok <0.001s>"
"#;

const BY_NAME: &str = "diagnose = true\nrerun_filter = \"sh checks.sh {tests}\"\n";

const FILES: &[(&str, &str)] = &[
    (".mason/mason.toml", SUITE),
    ("checks.sh", CHECKS),
    ("state.txt", "bad\n"),
];

fn tip(r: &R) -> String {
    let p =
        r.d.project(r.d.project_id_by_name("scratch").unwrap())
            .unwrap();
    mason_landing::git::rev_parse(&p.path, &p.base_ref())
        .unwrap()
        .trim()
        .to_string()
}

/// An incident of `alpha` seen red at the tip, with its fix task.
fn incident_of_alpha(r: &R) -> incident::Incident {
    let at = tip(r);
    let mut red = incident::Red::new(r.d.project_id_by_name("scratch").unwrap(), "only", &at);
    red.names = vec!["alpha".into()];
    incident::report(
        &r.d,
        &red,
        || None,
        || {
            Some(incident::Filing::urgent(
                "alpha is red".into(),
                "Make `alpha` pass.".into(),
            ))
        },
    )
    .expect("a fix task");
    incident::open_of(&r.d, "scratch").remove(0)
}

fn dismissal() -> Value {
    json!({"action": "dismiss", "reason": "it has gone"})
}

#[test]
fn a_dismissal_closes_only_after_the_names_pass_on_the_tip() {
    let setup = Setup {
        project: BY_NAME,
        files: FILES,
        ..Setup::default()
    };
    let r = rig_with(|_| json!([{"sh": "true"}]), false, setup);
    incident_of_alpha(&r);
    let key = red_base(&r, RED);
    // The fix is on the tip: the names pass there.
    r.s.push_files(&[("state.txt", "good\n")], "fix alpha");
    sh(&r.s.repo, &["fetch", "-q", "origin"]);
    let id = waiting(&r, &key, dismissal());
    diagproblem::settle(&r.d, id);
    wait_for("the dismissal", 180, || row_of(&r, id).0 == "dismissed");
    let a = row_of(&r, id).1;
    let said = a["reason"].as_str().unwrap();
    assert!(said.contains("alpha passed at"), "{said}");
    assert!(incident::open_of(&r.d, "scratch").is_empty());
    let closed = incident::all_of(&r.d, "scratch").remove(0);
    assert_eq!(closed.closed_by, tip(&r), "the run is the evidence");
}

#[test]
fn a_dismissal_of_a_red_that_stands_starts_one_more_diagnosis() {
    let setup = Setup {
        project: BY_NAME,
        files: FILES,
        ..Setup::default()
    };
    let r = rig_with(
        |_| {
            json!([{"call": {"tool": "submit_diagnosis",
                    "args": answer_with(dismissal())}}])
        },
        false,
        setup,
    );
    incident_of_alpha(&r);
    let key = red_base(&r, RED);
    let id = waiting(&r, &key, dismissal());
    diagproblem::settle(&r.d, id);
    // The one more diagnosis dismisses too: it is refused and left to the owner, no third one.
    let rows = || r.d.store.diagnoses(Some(0)).unwrap();
    wait_for("the second card left to the owner", 180, || {
        rows()
            .iter()
            .any(|x| x.id != id && x.status == "pending" && x.args.contains("\"left\""))
    });
    let (status, a) = row_of(&r, id);
    assert_eq!(status, "dismissed", "{a}");
    assert!(
        a["refuted"].as_str().unwrap().contains("alpha still fail"),
        "{a}"
    );
    assert_eq!(rows().len(), 2);
    let second = rows().into_iter().find(|x| x.id != id).unwrap();
    let facts =
        std::fs::read_to_string(diagcause::diagnosis_dir(&r.d, second.id).join("facts.json"))
            .unwrap();
    assert!(facts.contains("its dismissal was wrong"), "{facts}");
    assert_eq!(incident::open_of(&r.d, "scratch").len(), 1);
}

#[test]
fn an_incident_without_progress_gets_one_strong_session_then_an_alert() {
    let ask = json!({
        "ask": "Should alpha be changed or the code under it?",
        "why": "The two readings of the ticket cannot both hold.",
        "options": [{"label": "The code", "recommended": true}, {"label": "The test"}],
        "evidence": ["the ticket"],
        "key": "k"
    });
    let rec = tempfile::tempdir().unwrap();
    let go = rec.path().join("go");
    let setup = Setup {
        project: "diagnose = true\n",
        develop: Some(json!([
            {"sh": format!("while [ ! -f {} ] && kill -0 {} 2>/dev/null; do sleep 0.1; done", go.display(), std::process::id())},
            {"call": {"tool": "ask", "args": ask}}
        ])),
        ..Setup::default()
    };
    let r = rig_with(|_| json!([{"sh": "true"}]), false, setup);
    let i = incident_of_alpha(&r);
    let alert = || {
        mason_daemon::attention::alerts_now(&r.d)
            .into_iter()
            .find(|(k, _, _)| k == &format!("incident-stuck:scratch:{}", i.id))
    };
    // The clock starts at the later of the incident's opening and its current fix.
    let filed = task_of(&r.d, TaskId(i.fix.unwrap())).enqueued_at.0;
    let since = filed.max(i.opened_ms);
    let top = r.top();
    let hour = diagfollow::NO_PROGRESS_MS / 2;
    diagfollow::escalate_at(&r.d, since + hour);
    assert!(r.filed_since(top).is_empty(), "too soon");
    let config = r.d.cfg.config_dir.join("daemon.toml");
    std::fs::write(&config, "[diagnose]\nproblems_per_day = 1\n").unwrap();
    waiting(&r, "base:scratch:earlier", dismissal());
    diagfollow::escalate_at(&r.d, since + 2 * hour);
    assert!(r.filed_since(top).is_empty(), "daily budget spent");
    std::fs::write(&config, "[diagnose]\nproblems_per_day = 2\n").unwrap();
    diagfollow::escalate_at(&r.d, since + 2 * hour);
    let rows = r.d.store.diagnoses(Some(0)).unwrap();
    assert_eq!(
        diagproblem::spent_today(&rows, "scratch", since + 2 * hour),
        2
    );
    std::fs::write(&config, "[diagnose]\nproblems_per_day = 3\n").unwrap();
    diagfollow::escalate_at(&r.d, since + 3 * hour);
    let filed = r.filed_since(top);
    assert_eq!(filed.len(), 1, "one session: {filed:?}");
    let t = &filed[0];
    assert_eq!(t.priority, Priority::Urgent);
    assert!(t.body.contains("first bad commit"), "{}", t.body);
    assert!(t.body.contains("The attempt so far"), "{}", t.body);
    let want = diagproblem::route_models(&r.d, "scratch");
    let model = model_of(&r.overrides(t)).expect("a model");
    assert!(want["strong"].as_str().unwrap().starts_with(&model));
    assert_eq!(incident::open_of(&r.d, "scratch")[0].fix, Some(t.id.0));
    let exempt = r.d.store.meta("weekly-exempt:scratch").unwrap().unwrap();
    assert!(
        exempt.contains(&format!("[{},\"session\"", t.id.0)),
        "not counted towards the week: {exempt}"
    );
    assert!(alert().is_none(), "no alert while it works");
    std::fs::write(&go, "").unwrap();
    wait_for("the alert", 180, || alert().is_some());
    assert!(alert().unwrap().2.contains("asks you"));
}

#[test]
fn no_strong_session_while_the_fix_is_in_testing_and_one_after_it_failed_there() {
    let rec = tempfile::tempdir().unwrap();
    let red = rec.path().join("red");
    let wait = |file: &Path| {
        format!(
            "while [ ! -f {} ] && kill -0 {} 2>/dev/null; do sleep 0.1; done",
            file.display(),
            std::process::id()
        )
    };
    // The test step runs until `red` is there, and fails; the develop turn after it never ends.
    let checks = format!(
        "#!/bin/sh\n{}\necho \"test alpha ... FAILED <0.054s>\"\nexit 1\n",
        wait(&red)
    );
    let files = [(".mason/mason.toml", SUITE), ("checks.sh", checks.as_str())];
    let again = format!(
        "if [ -f {} ]; then {}; fi",
        red.display(),
        wait(&rec.path().join("never"))
    );
    let setup = Setup {
        project: "diagnose = true\n",
        files: &files,
        develop: Some(json!([
            {"sh": again},
            {"sh": TASK_SCRIPT_COMMIT},
            {"call": {"tool": "submit_change", "args": {"summary": "a try", "head": "$HEAD"}}}
        ])),
    };
    // Claims are not paused: the fix runs.
    let r = rig_with(|_| json!([{"sh": "true"}]), true, setup);
    let first = incident_of_alpha(&r);
    // The first fix is given up, and a later report files another: the clock is that one's.
    r.d.emit(EventKind::Canceled {
        task: TaskId(first.fix.unwrap()),
        delete_branch: false,
    })
    .unwrap();
    wait_for("a later millisecond", 30, || {
        mason_daemon::daemon::now_ms() > first.opened_ms
    });
    let i = incident_of_alpha(&r);
    let fix = TaskId(i.fix.unwrap());
    let since = task_of(&r.d, fix).enqueued_at.0;
    assert!(since > i.opened_ms, "{since} {}", i.opened_ms);
    let reaches = |want: State| {
        wait_for_reporting(
            &format!("the fix {want:?}"),
            180,
            || task_of(&r.d, fix).state == want,
            || describe_task(&r.d, fix),
        )
    };
    reaches(State::Testing);
    let top = r.top();
    let two = diagfollow::NO_PROGRESS_MS;
    diagfollow::escalate_at(&r.d, since + 2 * two);
    assert!(r.filed_since(top).is_empty(), "it is being proved");
    std::fs::write(&red, "").unwrap();
    reaches(State::Developing);
    diagfollow::escalate_at(&r.d, i.opened_ms + two);
    assert!(r.filed_since(top).is_empty(), "too soon for this fix");
    diagfollow::escalate_at(&r.d, since + two);
    assert_eq!(r.filed_since(top).len(), 1, "one session");
}
