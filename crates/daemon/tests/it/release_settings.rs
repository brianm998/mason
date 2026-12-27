// SPDX-License-Identifier: GPL-3.0-or-later

//! The gear's two halves on a configured project (#1703). How a train builds is the editor's
//! Release tab: an edit of `.mason/release.toml` in the draft, committed by apply and refused
//! when the base moved. When it builds is registration keys, set with preview and confirm and
//! no commit. The daemon picks both up.

use crate::support;
use mason_core::*;
use mason_daemon::{editor, Daemon};
use serde_json::{json, Value};
use std::sync::Arc;
use support::lw::*;
use support::*;

const GOOD: &str = r#"# SPDX-License-Identifier: GPL-3.0-or-later
schema = 1

[[train]]
name = "scratch"
tag = "v{version}-{build}"
provider = "script"
destinations = [{ kind = "github-draft" }]

[train.build]
input = "BUILD"

[train.script]
command = "scripts/release.sh"
"#;

const URL: &str = "/projects/scratch/settings";

fn world_with_release() -> W {
    world(
        "mode = \"direct\"\nwindow = \"30s\"\n",
        &[(".mason/release.toml", GOOD)],
    )
}

fn pid(w: &W) -> ProjectId {
    w.d.project_id_by_name("scratch").unwrap()
}

fn owner(w: &W) -> String {
    w.d.cfg.owner_names[0].clone()
}

fn post(d: &Arc<Daemon>, who: &str, body: Value) -> (u16, Value) {
    let d = d.clone();
    let who = who.to_string();
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async move {
            use tower::ServiceExt;
            let req = axum::http::Request::builder()
                .method("POST")
                .uri(URL)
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

fn registration(w: &W) -> String {
    std::fs::read_to_string(w.s.config_dir.join("projects/scratch.toml")).unwrap()
}

fn base_head(w: &W) -> String {
    sh(&w.s.origin, &["rev-parse", "main"]).trim().to_string()
}

fn nightly() -> Value {
    json!({
        "schedule.release-scratch.kind": "release",
        "schedule.release-scratch.train": "scratch",
        "schedule.release-scratch.at": "02:30",
        "schedule.release-scratch.when_drained": true,
        "schedule.release-scratch.settle": "15m",
        "schedule.release-scratch.min_gap": "2h",
    })
}

#[test]
fn the_trigger_keys_are_in_the_catalogue() {
    for k in [
        "schedule.x.train",
        "schedule.x.when_drained",
        "schedule.x.settle",
        "schedule.x.min_gap",
        "schedule.x.at",
        "schedule.x.after_run.workflow",
        "schedule.x.after_run.run_name",
    ] {
        assert!(mason_daemon::projsettings::find(k).is_some(), "{k}");
    }
}

#[test]
fn turning_on_the_nightly_trigger_is_a_registration_change_with_no_commit() {
    let w = world_with_release();
    let head = base_head(&w);
    let before = registration(&w);
    // A preview shows the diff and writes nothing.
    let (code, v) = post(&w.d, &owner(&w), json!({"set": nightly(), "preview": true}));
    assert_eq!(code, 200, "{v}");
    assert_eq!(v["result"], "preview");
    assert!(v["diff"].as_str().unwrap().contains("02:30"), "{v}");
    assert_eq!(registration(&w), before);
    assert!(w.d.project(pid(&w)).unwrap().schedules().is_empty());
    // Confirmed, it is written and the daemon reloads the schedule.
    let (code, v) = post(&w.d, &owner(&w), json!({"set": nightly(), "confirm": true}));
    assert_eq!(code, 200, "{v}");
    assert_eq!(v["result"], "applied");
    let text = registration(&w);
    assert!(
        text.contains("[schedule.release-scratch]") && text.contains("at = \"02:30\""),
        "{text}"
    );
    let rows = w.d.project(pid(&w)).unwrap().schedules();
    let row = rows.iter().find(|s| s.kind == "release").expect("a row");
    let rel = row.release.as_ref().unwrap();
    assert_eq!(rel.train.as_deref(), Some("scratch"));
    assert_eq!(rel.settings.nightly_at, Some(150));
    assert!(rel.settings.when_drained);
    assert_eq!(rel.settings.settle_ms, 15 * 60_000);
    assert_eq!(rel.settings.min_gap_ms, 2 * 3_600_000);
    assert_eq!(base_head(&w), head, "no commit was made");
}

#[test]
fn a_row_that_is_not_a_release_row_keeps_its_kind() {
    let w = world_with_release();
    let (code, v) = post(
        &w.d,
        &owner(&w),
        json!({"set": {"schedule.x.kind": "command"}, "confirm": true}),
    );
    assert_eq!(code, 400, "{v}");
    assert!(v.to_string().contains("only makes `release` rows"), "{v}");
}

#[test]
fn a_destination_change_is_an_editor_apply_with_the_expected_diff() {
    let w = world_with_release();
    editor::operate(
        &w.d,
        pid(&w),
        &json!({"op": "release_set_destinations", "train": "scratch",
                "destinations": [{"kind": "github-draft"}, {"kind": "testflight"}]}),
    )
    .unwrap();
    let m = editor::model(&w.d, pid(&w), "");
    let diff = m["diff"].as_str().unwrap();
    assert!(
        diff.contains("-destinations = [{ kind = \"github-draft\" }]")
            && diff.contains(
                "+destinations = [{ kind = \"github-draft\" }, { kind = \"testflight\" }]"
            ),
        "{diff}"
    );
    assert_eq!(
        m["release"]["trains"][0]["destinations"][1]["kind"],
        "testflight"
    );
    let v = editor::apply(&w.d, pid(&w), &owner(&w), "Add TestFlight").unwrap();
    assert_eq!(v["applied"], true);
    let shown = sh(&w.s.origin, &["show", "main:.mason/release.toml"]);
    assert!(shown.contains("{ kind = \"testflight\" }"), "{shown}");
    assert!(
        shown.contains("# SPDX-License-Identifier") && shown.contains("scripts/release.sh"),
        "the rest of the file is as it was"
    );
}

#[test]
fn the_tab_refuses_a_public_destination() {
    let w = world_with_release();
    for d in [
        json!({"kind": "appstore"}),
        json!({"kind": "play", "track": "production"}),
    ] {
        let e = editor::operate(
            &w.d,
            pid(&w),
            &json!({"op": "release_set_destinations", "train": "scratch",
                    "destinations": [{"kind": "github-draft"}, d]}),
        )
        .unwrap_err();
        assert!(e[0].contains("public"), "{e:?}");
    }
}

#[test]
fn an_apply_after_the_base_moved_is_a_409() {
    let w = world_with_release();
    editor::operate(
        &w.d,
        pid(&w),
        &json!({"op": "release_set", "train": "scratch", "key": "notes.style", "value": "user-facing"}),
    )
    .unwrap();
    let moved = GOOD.replace("v{version}-{build}", "r{version}-{build}");
    w.s.push_files(&[(".mason/release.toml", &moved)], "somebody edits release");
    let (code, why) = editor::apply(&w.d, pid(&w), &owner(&w), "x").unwrap_err();
    assert_eq!(code, 409, "{why}");
}

#[test]
fn saving_a_release_schedule_keeps_the_after_run_it_does_not_show() {
    let w = world_with_release();
    let path = w.s.config_dir.join("projects/scratch.toml");
    let after = "after_run = { workflow = \"gherkin.yml\", run_name = \"Gherkin: full\" }";
    let text = format!(
        "{}\n[schedule.release-scratch]\nkind = \"release\"\n{after}\n",
        registration(&w)
    );
    std::fs::write(&path, text).unwrap();
    let save = |set: Value| post(&w.d, &owner(&w), json!({"set": set, "confirm": true}));
    let (code, v) = save(json!({"schedule.release-scratch.min_gap": "2h"}));
    assert_eq!(code, 200, "{v}");
    assert!(registration(&w).contains(after), "{}", registration(&w));
    let (code, v) = save(json!({"schedule.release-scratch.at": "02:30"}));
    assert_ne!(code, 200, "{v}");
    assert!(v.to_string().contains("build the tip"), "{v}");
    assert!(!registration(&w).contains("02:30"));
}
