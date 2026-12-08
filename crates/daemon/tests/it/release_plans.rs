// SPDX-License-Identifier: GPL-3.0-or-later

//! Release plans (task 1700, decision 1848): a plan of tasks starts a build, or asks, when the
//! last member has landed; a member that is cancelled, fails or is deferred raises one card;
//! one open plan per train; the owner's alone. Over the real router, a scratch repository with
//! an origin and the fake provider. The `exit_` tests are run by scripts/exit/s2073.sh.

use crate::support::lw::*;
use crate::support::release_fake::{FakeRelease, Scenario};
use crate::support::*;
use mason_core::*;
use mason_daemon::releases::commands::Kit;
use mason_daemon::releases::githost::Judge;
use mason_daemon::releases::plans;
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

fn call(d: &Arc<Daemon>, method: &str, who: &str, path: &str, body: Value) -> (u16, Value) {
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

impl T {
    fn owner(&self, method: &str, path: &str, body: Value) -> (u16, Value) {
        call(&self.w.d, method, "brian", path, body)
    }

    fn set_ci(&self, ci: Ci) {
        *self.stub.ci.lock().unwrap() = ci;
    }

    fn pid(&self) -> ProjectId {
        self.w.d.project_id_by_name("scratch").unwrap()
    }

    /// A queued task that no agent will pick up (it is not before the far future).
    fn task(&self) -> TaskId {
        self.w
            .d
            .emit(EventKind::TaskFiled {
                project: self.pid(),
                title: "member".into(),
                body: String::new(),
                priority: Priority::Normal,
                trust: TrustSource::Owner,
                explored: true,
                proposed: false,
                blockers: vec![],
                not_before: Some(Timestamp(u64::MAX / 4)),
            })
            .unwrap();
        *self.w.d.world().unwrap().tasks.keys().max().unwrap()
    }

    fn land(&self, t: TaskId) {
        self.w
            .d
            .emit(EventKind::ClosedNoChange {
                task: t,
                reason: "plan test".into(),
            })
            .unwrap();
    }

    fn cancel_task(&self, t: TaskId) {
        self.w
            .d
            .emit(EventKind::Canceled {
                task: t,
                delete_branch: false,
            })
            .unwrap();
    }

    fn sync(&self) {
        plans::sync(&self.w.d);
    }

    fn plan(&self, id: u64) -> ReleasePlan {
        self.w.d.world().unwrap().plans[&PlanId(id)].clone()
    }

    fn create(&self, tasks: &[TaskId], action: &str) -> (u16, Value) {
        self.owner(
            "POST",
            "/releases/plans",
            json!({
                "project": "scratch", "tasks": tasks.iter().map(|t| t.0).collect::<Vec<_>>(),
                "action": action, "version": "1.2.3",
            }),
        )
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

    fn cards(&self) -> Vec<String> {
        self.w
            .d
            .landing()
            .attention()
            .into_iter()
            .filter(|(k, _, _)| k.contains("release-plan:"))
            .map(|(_, _, text)| text)
            .collect()
    }

    /// Wait for the plan's build to be recorded and finished.
    fn until_built(&self, plan: u64) -> BuildRecord {
        wait_for("the plan to start its build", 60, || {
            self.plan(plan).phase == PlanPhase::Closed("started".into())
        });
        let b = self.plan(plan).build.unwrap();
        wait_for("the build to end", 60, || {
            self.records().iter().any(|r| r.build == b && r.finished())
        });
        self.records().into_iter().find(|r| r.build == b).unwrap()
    }
}

fn three(t: &T) -> Vec<TaskId> {
    (0..3).map(|_| t.task()).collect()
}

#[test]
fn exit_progress_without_a_build() {
    let t = rig();
    let tasks = three(&t);
    let (code, r) = t.create(&tasks, "start");
    assert_eq!(code, 200, "{r}");
    assert_eq!(r["progress"], json!({"landed": 0, "total": 3}));
    t.land(tasks[0]);
    t.land(tasks[1]);
    t.sync();
    t.sync();
    let (_, r) = t.owner("GET", "/releases/plans/1", Value::Null);
    assert_eq!(r["progress"], json!({"landed": 2, "total": 3}), "{r}");
    assert_eq!(r["phase"], "open");
    assert!(t.records().is_empty());
    assert_eq!(t.fake.create_calls(), 0);
    assert!(t.cards().is_empty());
}

#[test]
fn exit_last_member_starts_one_build() {
    let t = rig();
    t.fake.script(Scenario::Ready);
    let tasks = three(&t);
    t.create(&tasks, "start");
    t.land(tasks[0]);
    t.land(tasks[1]);
    t.sync();
    assert!(t.records().is_empty());
    t.land(tasks[2]);
    // Several looks at once and after: still one build.
    let hs: Vec<_> = (0..3)
        .map(|_| {
            let d = t.w.d.clone();
            std::thread::spawn(move || plans::sync(&d))
        })
        .collect();
    for h in hs {
        h.join().unwrap();
    }
    let rec = t.until_built(1);
    t.sync();
    t.sync();
    assert_eq!(t.records().len(), 1);
    assert_eq!(t.fake.create_calls(), 1);
    assert_eq!(
        (rec.trigger.as_str(), rec.version.as_str()),
        ("plan", "1.2.3")
    );
    assert_eq!(rec.outcome, Some(ReleaseOutcome::Ready));
    assert_eq!(t.plan(1).build, Some(rec.build));
}

#[test]
fn exit_ask_waits_for_the_answer() {
    let t = rig();
    t.fake.script(Scenario::Ready);
    let tasks = three(&t);
    t.create(&tasks, "ask");
    for x in &tasks {
        t.land(*x);
    }
    t.sync();
    t.sync();
    let p = t.plan(1);
    assert_eq!(p.card.as_ref().map(|c| c.kind), Some(CardKind::AllLanded));
    assert_eq!(t.cards().len(), 1, "{:?}", t.cards());
    assert!(t.records().is_empty());
    // A wrong answer is refused; build starts it.
    let (code, _) = t.owner(
        "POST",
        "/releases/plans/1/answer",
        json!({"answer": "drop"}),
    );
    assert_eq!(code, 400);
    let (code, r) = t.owner(
        "POST",
        "/releases/plans/1/answer",
        json!({"answer": "build"}),
    );
    assert_eq!(code, 200, "{r}");
    let rec = t.until_built(1);
    assert_eq!(t.records().len(), 1);
    assert_eq!(rec.trigger, "plan");
    assert!(t.cards().is_empty());
}

#[test]
fn exit_cancelled_member_raises_one_card() {
    let t = rig();
    let tasks = three(&t);
    t.create(&tasks, "start");
    t.land(tasks[0]);
    t.land(tasks[1]);
    t.cancel_task(tasks[2]);
    for _ in 0..3 {
        t.sync();
    }
    let p = t.plan(1);
    let c = p.card.clone().expect("a card");
    assert_eq!((c.kind, c.task), (CardKind::Member, Some(tasks[2])));
    assert_eq!(t.cards().len(), 1, "{:?}", t.cards());
    assert!(t.cards()[0].contains(&format!("#{}", tasks[2])));
    assert!(t.records().is_empty());
    // Waiting keeps the plan and raises nothing more.
    let (code, _) = t.owner(
        "POST",
        "/releases/plans/1/answer",
        json!({"answer": "wait"}),
    );
    assert_eq!(code, 200);
    for _ in 0..3 {
        t.sync();
    }
    assert!(t.plan(1).card.is_none());
    assert!(t.cards().is_empty());
    assert!(t.records().is_empty());
}

#[test]
fn exit_a_deferred_member_raises_a_card_too() {
    let t = rig();
    let proposed =
        t.w.d
            .emit(EventKind::TaskFiled {
                project: t.pid(),
                title: "idea".into(),
                body: String::new(),
                priority: Priority::Normal,
                trust: TrustSource::Owner,
                explored: false,
                proposed: true,
                blockers: vec![],
                not_before: None,
            })
            .map(|_| *t.w.d.world().unwrap().tasks.keys().max().unwrap())
            .unwrap();
    t.create(&[proposed], "start");
    t.w.d.emit(EventKind::Deferred { task: proposed }).unwrap();
    t.sync();
    assert_eq!(t.plan(1).card.map(|c| c.kind), Some(CardKind::Member));
}

#[test]
fn exit_build_without_it() {
    let t = rig();
    t.fake.script(Scenario::Ready);
    let tasks = three(&t);
    t.create(&tasks, "start");
    t.land(tasks[0]);
    t.land(tasks[1]);
    t.cancel_task(tasks[2]);
    t.sync();
    let (code, r) = t.owner(
        "POST",
        "/releases/plans/1/answer",
        json!({"answer": "build"}),
    );
    assert_eq!(code, 200, "{r}");
    let rec = t.until_built(1);
    assert_eq!(t.records().len(), 1);
    assert_eq!(t.fake.create_calls(), 1);
    assert_eq!(rec.trigger, "plan");
    let p = t.plan(1);
    assert_eq!(p.live(), vec![tasks[0], tasks[1]]);
    assert_eq!(p.phase, PlanPhase::Closed("started".into()));
}

#[test]
fn exit_drop_answer_then_the_rest_builds() {
    let t = rig();
    t.fake.script(Scenario::Ready);
    let tasks = three(&t);
    t.create(&tasks, "start");
    t.land(tasks[0]);
    t.land(tasks[1]);
    t.cancel_task(tasks[2]);
    t.sync();
    t.owner(
        "POST",
        "/releases/plans/1/answer",
        json!({"answer": "drop"}),
    );
    t.until_built(1);
    assert_eq!(t.records().len(), 1);
}

#[test]
fn exit_a_refused_start_is_a_card_not_a_silent_build() {
    let t = rig();
    t.set_ci(Ci::Red);
    let tasks = three(&t);
    t.create(&tasks, "start");
    for x in &tasks {
        t.land(*x);
    }
    t.sync();
    wait_for("the refusal card", 60, || {
        t.plan(1).card.map(|c| c.kind) == Some(CardKind::Refused)
    });
    assert_eq!(t.plan(1).phase, PlanPhase::Open);
    t.sync();
    t.sync();
    assert_eq!(t.cards().len(), 1, "{:?}", t.cards());
    assert_eq!(t.fake.create_calls(), 0);
}

#[test]
fn exit_one_open_plan_per_train() {
    let t = rig();
    let tasks = three(&t);
    let (code, _) = t.create(&tasks, "ask");
    assert_eq!(code, 200);
    let (code, r) = t.create(&tasks[..1], "ask");
    assert_eq!(code, 409, "{r}");
    assert!(r["error"].as_str().unwrap().contains("open plan"), "{r}");
    t.owner("POST", "/releases/plans/1/cancel", Value::Null);
    assert_eq!(t.plan(1).phase, PlanPhase::Closed("cancelled".into()));
    let (code, _) = t.create(&tasks[..1], "ask");
    assert_eq!(code, 200);
}

#[test]
fn exit_add_and_drop_change_the_members() {
    let t = rig();
    let tasks = three(&t);
    t.create(&tasks[..2], "ask");
    let (code, r) = t.owner(
        "POST",
        "/releases/plans/1/add",
        json!({"tasks": [tasks[2].0]}),
    );
    assert_eq!(code, 200, "{r}");
    assert_eq!(r["progress"]["total"], 3);
    let (code, r) = t.owner(
        "POST",
        "/releases/plans/1/drop",
        json!({"tasks": [tasks[0].0]}),
    );
    assert_eq!(code, 200, "{r}");
    assert_eq!(r["progress"]["total"], 2);
    let (code, _) = t.owner("POST", "/releases/plans/1/drop", json!({"tasks": [999]}));
    assert_eq!(code, 404);
}

#[test]
fn exit_every_plan_command_is_the_owners_alone() {
    let t = rig();
    let tasks = three(&t);
    t.create(&tasks, "ask");
    for (path, body) in [
        (
            "/releases/plans",
            json!({"project": "scratch", "tasks": [1]}),
        ),
        ("/releases/plans/1/add", json!({"tasks": [1]})),
        ("/releases/plans/1/drop", json!({"tasks": [1]})),
        ("/releases/plans/1/cancel", Value::Null),
        ("/releases/plans/1/answer", json!({"answer": "build"})),
    ] {
        for who in ["viewer", ""] {
            let (code, r) = call(&t.w.d, "POST", who, path, body.clone());
            assert_eq!(code, 403, "{path} as {who:?}: {r}");
            assert!(
                r["error"].as_str().unwrap().contains("only the owner can"),
                "{r}"
            );
        }
    }
    let p = t.plan(1);
    assert_eq!(
        (p.phase.clone(), p.live().len(), p.force),
        (PlanPhase::Open, 3, false)
    );
    assert!(t.records().is_empty());
}
