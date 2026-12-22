// SPDX-License-Identifier: GPL-3.0-or-later

//! Release accounting (#1686): a scratch repository with one public build and one later
//! draft, three tasks landed after it (one docs-only), two tasks in flight and one on a
//! decision card. The snapshot says what each count holds, by task id, and the route reads
//! the snapshot without doing any git work.

use crate::support::lw::*;
use crate::support::*;
use mason_core::*;
use mason_daemon::releases::accounting;
use mason_daemon::Daemon;
use serde_json::Value;
use std::path::Path;
use std::sync::Arc;

pub(crate) const TRAIN: &str = r#"# SPDX-License-Identifier: GPL-3.0-or-later
schema = 1

[[train]]
name = "scratch"
tag = "v{version}-{build}"
provider = "script"
scope = { paths = ["src"], exclude = ["**/*.md"] }

[train.build]
input = "BUILD"

[train.script]
command = "scripts/release.sh"
"#;

pub(crate) fn get(d: &Arc<Daemon>, path: &str) -> (u16, Value) {
    let d = d.clone();
    let path = path.to_string();
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async move {
            use tower::ServiceExt;
            let req = axum::http::Request::builder()
                .method("GET")
                .uri(path)
                .body(axum::body::Body::empty())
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

fn build(d: &Arc<Daemon>, pid: ProjectId, version: &str, build: u64, public: bool) {
    d.emit(EventKind::ReleaseBuildCreated {
        project: pid,
        train: "scratch".into(),
        build,
        version: version.into(),
        tag: format!("v{version}-{build}"),
        base_sha: "abc".into(),
        trigger: "owner".into(),
        previous_build: None,
        last_public: None,
        landed: 0,
        incoming: 0,
        log_path: "/tmp/x.log".into(),
    })
    .unwrap();
    if public {
        d.emit(EventKind::ReleaseVisibilityChanged {
            project: pid,
            train: "scratch".into(),
            build,
            visibility: ReleaseVisibility::Public,
            observed: "published".into(),
        })
        .unwrap();
    }
}

/// Land task `n` the way the pipeline does: a branch named for it, merged with a merge commit.
pub(crate) fn land(repo: &Path, n: u64, file: &str) {
    let branch = format!("mason/scratch/t{n}");
    // The scratch clone may be behind what was pushed to origin: start from origin's tip.
    sh(repo, &["fetch", "-q", "origin"]);
    sh(repo, &["checkout", "-q", "-B", "main", "origin/main"]);
    sh(repo, &["checkout", "-q", "-b", &branch, "main"]);
    let path = repo.join(file);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, format!("t{n}\n")).unwrap();
    sh(repo, &["add", "-A"]);
    sh(repo, &["commit", "-q", "-m", &format!("work for t{n}")]);
    sh(repo, &["checkout", "-q", "main"]);
    sh(
        repo,
        &[
            "merge",
            "-q",
            "--no-ff",
            "-m",
            &format!("Merge branch '{branch}'"),
            &branch,
        ],
    );
    sh(repo, &["push", "-q", "origin", "main"]);
}

pub(crate) fn tag(repo: &Path, name: &str) {
    sh(repo, &["tag", name, "origin/main"]);
    sh(repo, &["push", "-q", "origin", name]);
}

fn file(d: &Arc<Daemon>, title: &str) -> TaskId {
    let pid = d.project_id_by_name("scratch").unwrap();
    let a = d
        .emit(EventKind::TaskFiled {
            project: pid,
            title: title.into(),
            body: String::new(),
            priority: Priority::Normal,
            trust: TrustSource::Owner,
            explored: false,
            proposed: false,
            blockers: vec![],
            not_before: None,
        })
        .unwrap();
    a.effects
        .iter()
        .find_map(|e| match e {
            Effect::TaskCreated { task } => Some(*task),
            _ => None,
        })
        .unwrap()
}

pub(crate) fn ids(v: &Value) -> Vec<u64> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|x| x.as_u64().unwrap())
        .collect()
}

#[test]
fn the_numbers_follow_the_builds_and_the_tasks() {
    let w = world(
        "mode = \"direct\"\nwindow = \"30s\"\n",
        &[(".mason/release.toml", TRAIN)],
    );
    mason_daemon::attention::pause(&w.d, "", "claims", "test", 3600).unwrap();
    let pid = w.d.project_id_by_name("scratch").unwrap();
    let repo = &w.s.repo;

    // Before the public build, before the draft, and after the draft.
    land(repo, 90, "src/old.rs");
    tag(repo, "v1.0.0-1");
    build(&w.d, pid, "1.0.0", 1, true);
    land(repo, 91, "src/between.rs");
    tag(repo, "v1.0.1-2");
    build(&w.d, pid, "1.0.1", 2, false);
    land(repo, 101, "src/a.rs");
    land(repo, 102, "src/b.rs");
    land(repo, 103, "src/notes.md");

    let a = file(&w.d, "in flight one");
    let b = file(&w.d, "in flight two");
    let c = file(&w.d, "on a card");
    w.d.emit(EventKind::Admitted {
        task: c,
        entry: None,
    })
    .unwrap();
    w.d.emit(EventKind::QuestionAsked {
        task: c,
        question: "which way?".into(),
    })
    .unwrap();

    // The route reads the snapshot; what the emits queued is worked out the same way.
    accounting::refresh(&w.d);
    wait_for("the snapshot shows the tasks", 120, || {
        accounting::refresh(&w.d);
        let (_, v) = get(&w.d, "/releases/accounting?project=scratch");
        let t = &v["trains"][0];
        // Every fact asserted below: a recompute the emits queued can land after this refresh and
        // replace the snapshot, so the wait is for the whole of what the test reads.
        ids(&t["in_flight"]) == vec![a.0, b.0]
            && t["waiting"].as_array().is_some_and(|x| x.len() == 1)
            && t["since_build"]["since"] == "v1.0.1-2"
            && t["since_build"]["tasks"].is_array()
            && ids(&t["since_build"]["tasks"]) == vec![101, 102]
            && t["since_public"]["tasks"].is_array()
            && ids(&t["since_public"]["tasks"]) == vec![91, 101, 102]
    });
    let (code, v) = get(&w.d, "/releases/accounting?project=scratch");
    assert_eq!(code, 200, "{v}");
    let t = &v["trains"][0];
    assert_eq!(t["train"], "scratch");
    assert_eq!(t["since_build"]["since"], "v1.0.1-2");
    assert_eq!(ids(&t["since_build"]["tasks"]), vec![101, 102]);
    assert_eq!(t["since_public"]["since"], "v1.0.0-1");
    assert_eq!(ids(&t["since_public"]["tasks"]), vec![91, 101, 102]);
    assert_eq!(ids(&t["in_flight"]), vec![a.0, b.0]);
    let waiting = t["waiting"].as_array().unwrap();
    assert_eq!(waiting.len(), 1, "{t}");
    assert_eq!(waiting[0]["task"], c.0);
    assert_eq!(waiting[0]["group"], "decision");

    // A new task is counted without anything asking for it: the emit queued the recompute.
    let d = file(&w.d, "later");
    wait_for("the new task is counted in flight", 120, || {
        let (_, v) = get(&w.d, "/releases/accounting?project=scratch");
        ids(&v["trains"][0]["in_flight"]).contains(&d.0)
    });

    let (code, _) = get(&w.d, "/releases/accounting?project=nope");
    assert_eq!(code, 404);
}
