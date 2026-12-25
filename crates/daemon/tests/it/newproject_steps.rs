// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]
// Unix-only: the chmod checks use std::os::unix permissions (PermissionsExt::from_mode).

//! Setup steps of a New Project session (task 2115): the agent proposes them, the owner ticks
//! them, the daemon runs each step's read-only check, and Create waits for the checked ones. The
//! agent is the scripted fake; the host is a tiny GitHub API on loopback that tells tokens apart
//! by their text. Nothing here waits for a time, only for the events the session stores.

use crate::support;
use mason_daemon::Daemon;
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;
use support::*;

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
            let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
                .await
                .unwrap();
            (
                status,
                serde_json::from_slice(&bytes).unwrap_or(Value::Null),
            )
        })
}

/// A GitHub on loopback that answers `GET /user` by the token in the request: `good-token` works
/// and reports the scope `repo`, `plain-token` works and reports no scopes header, anything else
/// is a 401.
fn fake_host() -> (String, listener::Listener) {
    let (addr, server) = listener::Listener::start(move |connections| {
        std::thread::scope(|scope| {
            for mut c in connections {
                scope.spawn(move || {
                let mut buf = vec![0u8; 8192];
                let n = c.read(&mut buf).unwrap_or(0);
                let head = String::from_utf8_lossy(&buf[..n]).to_string();
                let (status, extra) = if head.contains("good-token") {
                    (200, "x-oauth-scopes: repo\r\n")
                } else if head.contains("plain-token") {
                    (200, "")
                } else {
                    (401, "")
                };
                let body = if status == 200 {
                    json!({"login": "fakeme"})
                } else {
                    json!({"message": "Bad credentials"})
                }
                .to_string();
                let _ = write!(
                    c,
                    "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\n{extra}content-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                });
            }
        });
    });
    (format!("http://{addr}"), server)
}

struct T {
    _server: listener::Listener,
    _s: Scratch,
    d: Arc<Daemon>,
    root: tempfile::TempDir,
    owner: String,
    script: std::path::PathBuf,
}

fn world() -> T {
    crate::newproject::throwaway_agents();
    let s = Scratch::new("true", json!({"steps": {"newproject": []}}));
    s.write_project("scratch", "true", "");
    let root = tempfile::tempdir().unwrap();
    let roots = vec![root.path().to_path_buf()];
    let (api, server) = fake_host();
    let d = s.start_with(|c| {
        c.onboarding.roots = roots;
        c.newproject.github_api = api;
    });
    let owner = d.cfg.owner_names[0].clone();
    let script = s.script.clone();
    T {
        _server: server,
        _s: s,
        d,
        root,
        owner,
        script,
    }
}

fn rescript(t: &T, turns: Vec<Value>) {
    std::fs::write(
        &t.script,
        json!({"steps": {"newproject": turns}}).to_string(),
    )
    .unwrap();
}

fn propose(steps: Value) -> Value {
    json!({"call": {"tool": "propose_steps", "args": {"steps": steps, "why": "w"}}})
}

fn local_ready() -> Vec<Value> {
    vec![
        json!({"call": {"tool": "update_brief", "args": {"name": "Notes", "id": "notes",
            "summary": "A notes app", "audience": "me", "platforms": ["CLI"], "stack": ["rust"],
            "host": "local", "directory": "notes"}}}),
        json!({"sh": "printf '# Notes\\n' > README.md"}),
        json!({"call": {"tool": "draft_files", "args": {"files": [{"path": "README.md", "reason": "r"}]}}}),
        json!({"call": {"tool": "ready_to_create", "args": {"summary": "s", "owner_confirmed": true}}}),
    ]
}

fn open(t: &T) -> u64 {
    let (code, v) = call(&t.d, "POST", &t.owner, "/newproject", json!({}));
    assert_eq!(code, 200, "{v}");
    v["session"]["id"].as_u64().unwrap()
}

fn wait_idle(d: &Arc<Daemon>, id: u64, turns: u32) {
    wait_for("the reply to finish", 60, || {
        d.store
            .owner_session(id)
            .unwrap()
            .is_some_and(|s| s.state == "open" && s.turns >= turns)
    });
}

fn steps_of(t: &T, id: u64) -> Value {
    let (code, v) = call(
        &t.d,
        "GET",
        &t.owner,
        &format!("/newproject/{id}/steps"),
        json!(null),
    );
    assert_eq!(code, 200, "{v}");
    v
}

fn tick(t: &T, id: u64, n: usize, state: &str) -> Value {
    let (code, v) = call(
        &t.d,
        "POST",
        &t.owner,
        &format!("/newproject/{id}/steps/{n}"),
        json!({"state": state}),
    );
    assert_eq!(code, 200, "{v}");
    v
}

fn two_steps(token: &std::path::Path) -> Value {
    json!([
        {"host": "any", "run": "chmod 600 token-file", "why": "keep the token private",
         "check": format!("file:{}", token.display())},
        {"host": "any", "url": "https://github.com/settings/personal-access-tokens/new",
         "why": "the token must work",
         "check": format!("host_token:github:file:{}:repo", token.display())}
    ])
}

#[test]
fn ticking_runs_the_checks_and_the_token_never_reaches_a_message() {
    let t = world();
    let token = t.d.cfg.config_dir.join("notes-github-token");
    rescript(
        &t,
        vec![json!([propose(two_steps(&token)), {"say": "Steps are up."}])],
    );
    let id = open(&t);
    wait_idle(&t.d, id, 1);
    let v = steps_of(&t, id);
    assert_eq!(v["version"], 1);
    assert_eq!(v["steps"].as_array().unwrap().len(), 2);
    assert_eq!(v["blocking"], json!([1, 2]));

    // Before the file exists the first tick fails.
    let v = tick(&t, id, 1, "done");
    assert_eq!(v["steps"][0]["check"]["status"], "failed");
    // With mode 0644 it fails with the chmod hint.
    std::fs::write(&token, "good-token").unwrap();
    std::fs::set_permissions(&token, std::fs::Permissions::from_mode(0o644)).unwrap();
    let v = tick(&t, id, 1, "done");
    assert_eq!(v["steps"][0]["check"]["status"], "failed");
    assert!(v["steps"][0]["check"]["text"]
        .as_str()
        .unwrap()
        .contains("chmod 600"));
    // The failure is in the chat for the agent.
    let notices = t.d.store.owner_messages(id, 0).unwrap();
    assert!(notices
        .iter()
        .any(|m| m.kind == "notice" && m.text.contains("chmod 600")));
    // With mode 0600 both pass.
    std::fs::set_permissions(&token, std::fs::Permissions::from_mode(0o600)).unwrap();
    let v = tick(&t, id, 1, "done");
    assert_eq!(v["steps"][0]["check"]["status"], "ok");
    let v = tick(&t, id, 2, "done");
    assert_eq!(v["steps"][1]["check"]["status"], "ok", "{v}");
    assert_eq!(v["blocking"], json!([]));

    // A token the host refuses fails its step.
    std::fs::write(&token, "wrong-value").unwrap();
    let v = tick(&t, id, 2, "done");
    assert_eq!(v["steps"][1]["check"]["status"], "failed");

    // The token's text is in no message and no check result.
    let all = format!(
        "{:?}{}{}",
        t.d.store.owner_messages(id, 0).unwrap(),
        steps_of(&t, id),
        mason_daemon::newproject_steps::context(&t.d, id)
    );
    assert!(!all.contains("good-token") && !all.contains("wrong-value"));
}

#[test]
fn create_stays_refused_while_a_checked_step_is_not_passed_or_skipped() {
    let t = world();
    let token = t.d.cfg.config_dir.join("notes-github-token");
    let mut turn = local_ready();
    turn.push(propose(two_steps(&token)));
    rescript(&t, vec![Value::Array(turn)]);
    let id = open(&t);
    wait_idle(&t.d, id, 1);
    let create = format!("/newproject/{id}/create");
    let (code, v) = call(&t.d, "POST", &t.owner, &create, json!({}));
    assert_eq!((code, &v["code"]), (409, &json!("steps_pending")), "{v}");
    assert!(!t.root.path().join("notes").exists());
    // Ticked but failing: still refused. Skipped: allowed through.
    tick(&t, id, 1, "done");
    let (code, v) = call(&t.d, "POST", &t.owner, &create, json!({}));
    assert_eq!((code, &v["code"]), (409, &json!("steps_pending")), "{v}");
    tick(&t, id, 1, "skipped");
    tick(&t, id, 2, "skipped");
    let (code, v) = call(&t.d, "POST", &t.owner, &create, json!({}));
    assert_eq!(code, 200, "{v}");
    assert!(t.root.path().join("notes").is_dir());
}

#[test]
fn a_revision_bumps_the_version_and_keeps_the_ticks_of_unchanged_steps() {
    let t = world();
    let token = t.d.cfg.config_dir.join("notes-github-token");
    let first = two_steps(&token);
    let mut second = first.clone();
    second[1]["why"] = json!("the token must work, with repo access");
    rescript(
        &t,
        vec![
            json!([propose(first)]),
            json!([{"call": {"tool": "revise_steps", "args": {"option": 1, "steps": second, "why": "fixed"}}}]),
        ],
    );
    let id = open(&t);
    wait_idle(&t.d, id, 1);
    tick(&t, id, 1, "skipped");
    tick(&t, id, 2, "skipped");

    // The owner writes in the Instructions dialog: the same session, with the steps as context.
    let ctx = mason_daemon::newproject_steps::context(&t.d, id);
    assert!(
        ctx.contains("Version 1") && ctx.contains("[skipped]"),
        "{ctx}"
    );
    let (code, v) = call(
        &t.d,
        "POST",
        &t.owner,
        &format!("/sessions/{id}/messages"),
        json!({"text": "the second step does not work for me"}),
    );
    assert_eq!(code, 200, "{v}");
    wait_idle(&t.d, id, 2);

    let v = steps_of(&t, id);
    assert_eq!(v["version"], 2, "{v}");
    assert_eq!(
        v["steps"][0]["state"], "skipped",
        "unchanged step keeps its tick"
    );
    assert_eq!(
        v["steps"][1]["state"], "pending",
        "a changed step starts again"
    );
}

#[test]
fn a_file_check_outside_the_config_directory_is_refused_when_proposed() {
    let t = world();
    rescript(
        &t,
        vec![json!([propose(json!([
            {"host": "any", "run": "x", "why": "w", "check": "file:/etc/passwd"}])),
            {"say": "ok"}])],
    );
    let id = open(&t);
    wait_idle(&t.d, id, 1);
    assert_eq!(steps_of(&t, id)["version"], 0);
}

#[test]
fn a_viewer_cannot_see_or_tick_steps() {
    let t = world();
    for (m, p) in [
        ("GET", "/newproject/1/steps"),
        ("POST", "/newproject/1/steps/1"),
    ] {
        let (c, _) = call(&t.d, m, "viewer:7", p, json!({"state": "done"}));
        assert_eq!(c, 403, "{m} {p}");
    }
}
