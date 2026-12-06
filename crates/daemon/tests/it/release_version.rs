// SPDX-License-Identifier: GPL-3.0-or-later

//! `GET /releases/version` (#1685): a scratch repository tagged with drafts and a public
//! build, the records beside it, and the engine's answer: the default version, the next build
//! number, and a refusal that names its rule.

use crate::support::lw::*;
use crate::support::*;
use mason_core::*;
use mason_daemon::Daemon;
use serde_json::Value;
use std::sync::Arc;

const TRAIN: &str = r#"# SPDX-License-Identifier: GPL-3.0-or-later
schema = 1

[[train]]
name = "scratch"
tag = "v{version}-{build}"
provider = "script"

[train.build]
input = "BUILD"

[train.script]
command = "scripts/release.sh"
"#;

fn get(d: &Arc<Daemon>, path: &str) -> (u16, Value) {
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
        landed: 1,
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

fn push_tag(w: &W, tag: &str) {
    sh(&w.s.repo, &["tag", tag, "origin/main"]);
    sh(&w.s.repo, &["push", "-q", "origin", tag]);
}

fn ask(w: &W, query: &str) -> (u16, Value) {
    get(&w.d, &format!("/releases/version?project=scratch{query}"))
}

#[test]
fn the_version_route_follows_drafts_and_public_builds() {
    let w = world(
        "mode = \"direct\"\nwindow = \"30s\"\n",
        &[(".mason/release.toml", TRAIN)],
    );
    let pid = w.d.project_id_by_name("scratch").unwrap();
    for t in ["v3.0.3-11", "v3.0.4-12", "v3.0.4-13", "ci-assets"] {
        push_tag(&w, t);
    }
    build(&w.d, pid, "3.0.3", 11, true);
    build(&w.d, pid, "3.0.4", 12, false);
    build(&w.d, pid, "3.0.4", 13, false);

    let (code, v) = ask(&w, "");
    assert_eq!(code, 200, "{v}");
    assert_eq!(v["last_public"]["version"], "3.0.3");
    assert_eq!(v["newest"]["tag"], "v3.0.4-13");
    assert_eq!(v["default_version"], "3.0.4");
    assert_eq!(v["next_build"], 14);
    assert_eq!(v["check"], Value::Null);

    let (_, v) = ask(&w, "&train=scratch&check=3.0.4");
    assert_eq!(v["check"]["ok"], true);
    assert_eq!(v["check"]["tag"], "v3.0.4-14");

    // Build 13 turns public: the default moves on, the build number does not reset.
    w.d.emit(EventKind::ReleaseVisibilityChanged {
        project: pid,
        train: "scratch".into(),
        build: 13,
        visibility: ReleaseVisibility::Public,
        observed: "published".into(),
    })
    .unwrap();
    let (_, v) = ask(&w, "");
    assert_eq!(
        (v["default_version"].as_str(), v["next_build"].as_u64()),
        (Some("3.0.5"), Some(14))
    );

    // A draft of a higher version makes the in-between ones refuse.
    push_tag(&w, "v3.0.7-14");
    build(&w.d, pid, "3.0.7", 14, false);
    for (typed, rule) in [
        ("v3.1", "well-formed"),
        ("3.0.4", "above-last-public"),
        ("3.0.5", "not-below-newest"),
    ] {
        let (code, v) = ask(&w, &format!("&check={typed}"));
        assert_eq!(code, 200);
        assert_eq!(v["check"]["ok"], false, "{typed}");
        assert_eq!(v["check"]["rule"], rule, "{typed}");
    }
    let (_, v) = ask(&w, "&check=3.0.7");
    assert_eq!(
        (v["default_version"].as_str(), v["next_build"].as_u64()),
        (Some("3.0.7"), Some(15))
    );
    assert_eq!(v["check"]["ok"], true);
}

#[test]
fn the_version_route_says_what_is_missing() {
    let w = world("mode = \"direct\"\nwindow = \"30s\"\n", &[]);
    assert_eq!(get(&w.d, "/releases/version").0, 400);
    assert_eq!(get(&w.d, "/releases/version?project=nope").0, 404);
    // No release.toml on the base branch: nothing to read.
    assert_eq!(ask(&w, "").0, 400);
    let w = world(
        "mode = \"direct\"\nwindow = \"30s\"\n",
        &[(".mason/release.toml", TRAIN)],
    );
    assert_eq!(ask(&w, "&train=nope").0, 404);
    // No tags and no records: the first build.
    let (code, v) = ask(&w, "");
    assert_eq!((code, v["next_build"].as_u64()), (200, Some(1)));
    assert_eq!(v["default_version"], "0.1.0");
}
