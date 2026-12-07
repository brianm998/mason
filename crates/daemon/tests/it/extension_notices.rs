// SPDX-License-Identifier: GPL-3.0-or-later

//! Extension notices (s1752): a `notice:<name>` provider on the base tip is checked, its answer
//! becomes an action banner, and the owner's click runs its action. The 5-minute interval is a
//! constant these tests never wait for: they call the check directly.

#![cfg(unix)]

use crate::support::*;
use mason_daemon::{attention, notices, plugins, views, Daemon};
use serde_json::{json, Value};
use std::sync::Arc;

const NOTICE_PY: &str = include_str!("../../../../docs/examples/plugins/notice-demo/notice.py");
const MANIFEST: &str = "name = \"notice-demo\"\nversion = \"1.0.0\"\nprotocol = 3\nprovides = [\"notice:demo\"]\nrun = \"python3 notice.py\"\n";

fn world(extra: &str) -> (Scratch, Arc<Daemon>) {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project("scratch", "true", extra);
    s.push_files(
        &[
            (".mason/extensions/notice-demo/manifest.toml", MANIFEST),
            (".mason/extensions/notice-demo/notice.py", NOTICE_PY),
        ],
        "a notice extension",
    );
    let d = s.start_with(|c| c.owner_names = vec!["owner".into()]);
    (s, d)
}

fn pid(d: &Arc<Daemon>) -> mason_core::ProjectId {
    d.project_id_by_name("scratch").unwrap()
}

fn approve(d: &Arc<Daemon>) {
    let p = d.project(pid(d)).unwrap();
    plugins::approve(d, p, "notice-demo", "owner").unwrap();
}

/// The fixture shows while `<repo>/.notice-demo/pending` exists.
fn pending(s: &Scratch, text: Option<&str>) {
    let dir = s.repo.join(".notice-demo");
    let _ = std::fs::remove_file(dir.join("pending"));
    if let Some(t) = text {
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("pending"), format!("{t}\n")).unwrap();
    }
}

fn keys(d: &Arc<Daemon>, prefix: &str) -> Vec<(String, String, String)> {
    attention::alerts_now(d)
        .into_iter()
        .filter(|a| a.0.starts_with(prefix))
        .collect()
}

fn banners(d: &Arc<Daemon>) -> Vec<mason_protocol::Banner> {
    attention::sync_alerts(d);
    views::Ctx::new(d, &d.world().unwrap())
        .header("")
        .banners
        .into_iter()
        .filter(|b| b.action.starts_with("notice:"))
        .collect()
}

fn post(d: &Arc<Daemon>, who: &str, path: &str) -> (u16, Value) {
    let d = d.clone();
    let (who, path) = (who.to_string(), path.to_string());
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async move {
            use tower::ServiceExt;
            let req = axum::http::Request::builder()
                .method("POST")
                .uri(path)
                .header("x-mason-as", who)
                .body(axum::body::Body::empty())
                .unwrap();
            let resp = mason_daemon::http::api_router(d)
                .oneshot(req)
                .await
                .unwrap();
            let status = resp.status().as_u16();
            let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
                .await
                .unwrap();
            (status, serde_json::from_slice(&bytes).unwrap_or_default())
        })
}

#[test]
fn a_showing_notice_is_an_action_banner_and_clears_when_the_check_says_so() {
    let (s, d) = world("");
    approve(&d);
    pending(&s, Some("2 horizon submissions to review"));
    notices::check_now(&d, pid(&d));
    let a = keys(&d, "notice:");
    assert_eq!(a.len(), 1, "{a:?}");
    assert_eq!(a[0].0, "notice:scratch/demo");
    assert_eq!(a[0].1, "notice");
    assert_eq!(a[0].2, "2 horizon submissions to review");
    let b = banners(&d);
    assert_eq!(b.len(), 1, "{b:?}");
    assert_eq!(b[0].level, "action");
    assert_eq!(b[0].action, "notice:scratch/demo");
    assert_eq!(b[0].action_label, "Review");
    assert_eq!(b[0].target, "");
    assert_eq!(b[0].text, "2 horizon submissions to review");

    // Another project's bar does not show it.
    let other = views::Ctx::new(&d, &d.world().unwrap()).header("elsewhere");
    assert!(other
        .banners
        .iter()
        .all(|b| !b.action.starts_with("notice:")));

    pending(&s, None);
    notices::check_now(&d, pid(&d));
    assert!(keys(&d, "notice:").is_empty());
    assert!(banners(&d).is_empty());
}

#[test]
fn an_unapproved_provider_runs_nothing_and_raises_one_approval_alert() {
    let (s, d) = world("");
    pending(&s, Some("never shown"));
    notices::check_now(&d, pid(&d));
    notices::check_now(&d, pid(&d));
    assert!(keys(&d, "notice:").is_empty(), "nothing ran");
    let a = keys(&d, "notice-approval:");
    assert_eq!(a.len(), 1, "{a:?}");
    assert_eq!(a[0].0, "notice-approval:scratch/notice-demo");
    assert_eq!(a[0].1, "needs_you");
    assert!(
        a[0].2
            .contains("mason extension approve notice-demo --project scratch"),
        "{a:?}"
    );
    approve(&d);
    notices::check_now(&d, pid(&d));
    assert!(keys(&d, "notice-approval:").is_empty());
    assert_eq!(keys(&d, "notice:").len(), 1);
}

#[test]
fn three_failed_checks_in_a_row_raise_one_alert_and_a_success_clears_it() {
    let (s, d) = world("");
    approve(&d);
    pending(&s, Some("kept"));
    notices::check_now(&d, pid(&d));
    assert_eq!(keys(&d, "notice:").len(), 1);
    // From now on the plugin crashes in its check.
    let dir = s.repo.join(".notice-demo");
    std::fs::write(dir.join("broken"), "").unwrap();
    for n in 1..=3 {
        notices::check_now(&d, pid(&d));
        let failed = keys(&d, "notice-failed:");
        if n < 3 {
            assert!(failed.is_empty(), "after {n}: {failed:?}");
        } else {
            assert_eq!(failed.len(), 1, "{failed:?}");
            assert_eq!(failed[0].0, "notice-failed:scratch/demo");
            assert_eq!(failed[0].1, "failed");
            assert!(failed[0].2.contains("plugin-logs"), "{failed:?}");
        }
        // The previous answer stands while checks fail.
        assert_eq!(keys(&d, "notice:").len(), 1, "after {n}");
    }
    std::fs::remove_file(dir.join("broken")).unwrap();
    std::fs::remove_file(dir.join("pending")).unwrap();
    notices::check_now(&d, pid(&d));
    assert!(keys(&d, "notice-failed:").is_empty());
    assert!(keys(&d, "notice:").is_empty());
}

#[test]
fn only_the_owner_runs_the_action_and_it_is_checked_again() {
    let (s, d) = world("");
    approve(&d);
    pending(&s, Some("1 thing"));
    notices::check_now(&d, pid(&d));
    let acted = s.repo.join(".notice-demo/acted");

    let (code, v) = post(&d, "stranger", "/notices/scratch/demo/act");
    assert_eq!(code, 403, "{v}");
    assert!(!acted.exists(), "a non-owner ran nothing");

    pending(&s, None);
    let (code, v) = post(&d, "owner", "/notices/scratch/demo/act");
    assert_eq!(code, 200, "{v}");
    assert_eq!(v["ok"], true);
    assert_eq!(v["message"], "marked as reviewed");
    assert!(acted.exists(), "notice.act ran");
    assert!(
        keys(&d, "notice:").is_empty(),
        "the check ran again at once"
    );

    let (code, _) = post(&d, "owner", "/notices/scratch/nothing/act");
    assert_eq!(code, 404);
}

#[test]
fn a_finished_command_schedule_triggers_a_check() {
    let (s, d) =
        world("\n[schedule.cmd]\nkind = \"command\"\nevery = \"1h\"\ncommand = \"true\"\n");
    approve(&d);
    pending(&s, Some("after the drain"));
    assert!(keys(&d, "notice:").is_empty(), "nothing checked yet");
    let p = d.project(pid(&d)).unwrap().clone();
    let spec = p.schedules().into_iter().find(|x| x.name == "cmd").unwrap();
    mason_daemon::schedule::run_at(&d, &p, &spec, 1_800_000_000_000);
    wait_for("the check after the schedule", 60, || {
        !keys(&d, "notice:").is_empty()
    });
}

#[test]
fn the_cli_runs_the_action_and_prints_its_message() {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.push_files(
        &[
            (".mason/extensions/notice-demo/manifest.toml", MANIFEST),
            (".mason/extensions/notice-demo/notice.py", NOTICE_PY),
        ],
        "a notice extension",
    );
    // Approve exactly these bytes, as `mason extension approve` would.
    s.prefetch();
    let scan = plugins::scan_commit(&s.repo, "origin/main");
    let hash = scan.get("notice-demo").unwrap().hash.clone();
    plugins::record_approval(
        &s.config_dir,
        "scratch",
        &plugins::Approval {
            name: "notice-demo".into(),
            hash,
            by: "owner".into(),
            at_ms: 1,
        },
    )
    .unwrap();
    let mut m = s.masond(&[], &[]);
    s.wait_daemon(&mut m);
    let out = s.mason(&["notice", "act", "scratch/demo"]);
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    assert!(out.status.success(), "{out:?}");
    assert!(text.contains("marked as reviewed"), "{text}");
    assert!(s.repo.join(".notice-demo/acted").exists());
    let out = s.mason(&["notice", "act", "scratch"]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("<project>/<name>"));
}
