// SPDX-License-Identifier: GPL-3.0-or-later

//! #2378: the daemon derives who is calling. Against a daemon served by `serve_until` on port 0
//! (the loopback guard and the route access table) and the LAN router: an agent's run token is
//! an `Agent` whatever name it writes, the owner secret is `OwnerLocal`, a device is a `Device`.
//! No timing assertions.

use crate::support::*;
use mason_core::*;
use mason_daemon::Daemon;
use mason_protocol::client::Client;
use mason_protocol::*;
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;

pub(super) const SELF: &str = "[self]\nmax_open = 1\nper_week = 50\nmax_steps = 500\n";

pub(super) struct Served {
    pub(super) d: Arc<Daemon>,
    pub(super) port: u16,
    secret: String,
    _s: Scratch,
}

pub(super) fn served(extra: &str) -> Served {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project("scratch", "true", extra);
    let d = s.start_with(|c| {
        c.owner_names = vec!["brian".into()];
        c.port = 0;
    });
    // Nothing may start on its own: the tests look at what the API changed.
    mason_daemon::attention::pause(&d, "", "claims", "test", 3600).unwrap();
    let d2 = d.clone();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let _ = rt.block_on(mason_daemon::http::serve_until(d2, std::future::pending()));
    });
    let info = d.cfg.info_path();
    let mut port = 0;
    wait_for("the socket to be served", 20, || {
        std::fs::read_to_string(&info)
            .ok()
            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
            .and_then(|v| v["port"].as_u64())
            .map(|p| port = p as u16)
            .is_some()
    });
    let secret = owner_secret_in(&d.cfg.data_dir);
    Served {
        d,
        port,
        secret,
        _s: s,
    }
}

/// One request over real TCP: the status and the JSON body.
pub(super) fn call(
    port: u16,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &Value,
) -> (u16, Value) {
    let body = body.to_string();
    let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    let mut req = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\
         Content-Type: application/json\r\nContent-Length: {}\r\n",
        body.len()
    );
    for (k, v) in headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    req.push_str("\r\n");
    req.push_str(&body);
    s.write_all(req.as_bytes()).unwrap();
    let mut text = String::new();
    s.read_to_string(&mut text).unwrap();
    let status = text
        .split(' ')
        .nth(1)
        .and_then(|c| c.parse().ok())
        .unwrap_or(0);
    let json =
        serde_json::from_str(text.split("\r\n\r\n").nth(1).unwrap_or("")).unwrap_or(Value::Null);
    (status, json)
}

/// A live step run for a fresh task: the task and its run.
pub(super) fn live_run(d: &Arc<Daemon>, title: &str) -> (TaskId, u64) {
    let t = file_task(d, title);
    live_run_of(d, t)
}

/// A live step run for `t`, which has none yet.
pub(super) fn live_run_of(d: &Arc<Daemon>, t: TaskId) -> (TaskId, u64) {
    d.emit(EventKind::Admitted {
        task: t,
        entry: None,
    })
    .unwrap();
    let w = d.world().unwrap();
    let run = w
        .step_runs
        .values()
        .find(|r| r.task == t && r.outcome.is_none())
        .unwrap_or_else(|| panic!("task {t:?} has no open step run after admission"))
        .id
        .0;
    (t, run)
}

pub(super) fn token(s: &Served, run: u64) -> String {
    mason_daemon::principal::make_token(&s.secret, run)
}

/// What an owner action would change: the task, and the records of what was done to it.
fn state_of(d: &Arc<Daemon>, t: TaskId) -> String {
    format!(
        "{:?} {} {}",
        task_of(d, t),
        d.store.interventions(0).unwrap().len(),
        d.store.quarantined(0).map(|q| q.len()).unwrap_or(0),
    )
}

#[test]
fn a_run_token_never_acts_as_the_owner_whatever_name_it_writes() {
    let s = served(SELF);
    let (_agent_task, run) = live_run(&s.d, "The agent's own");
    let target = file_task_as(
        &s.d,
        "Waits for the owner",
        "body",
        false,
        TrustSource::Owner,
        true,
    );
    let before = state_of(&s.d, target);
    let tok = token(&s, run);
    let hdr = [
        ("x-mason-run-token", tok.as_str()),
        ("x-mason-as", "brian"),
        ("x-mason-client", "cli"),
    ];
    let id = target.0;
    let calls: Vec<(String, Value)> = vec![
        (format!("/tasks/{id}/approve"), json!({})),
        (
            format!("/tasks/{id}/approve-protected"),
            json!({"on": true}),
        ),
        (format!("/tasks/{id}/waive-weakening"), json!({})),
        (format!("/tasks/{id}/force"), json!({"as": "brian"})),
        (format!("/tasks/{id}/land-now"), json!({"as": "brian"})),
        (
            format!("/tasks/{id}/skip"),
            json!({"all": true, "reason": "r", "owner": "brian"}),
        ),
        (
            "/quarantine".to_string(),
            json!({"suite": "s", "test": "t", "days": 1, "reason": "r", "owner": "brian"}),
        ),
        (
            format!("/tasks/{id}/answer"),
            json!({"answer": "1", "as": "brian"}),
        ),
        (format!("/tasks/{id}/budget"), json!({"add_s": 60})),
    ];
    for (path, body) in &calls {
        let (code, out) = call(s.port, "POST", path, &hdr, body);
        assert_eq!(code, 403, "{path}: {out}");
    }
    assert_eq!(
        state_of(&s.d, target),
        before,
        "an owner action took effect"
    );
}

#[test]
fn an_agent_files_as_an_agent_and_the_caps_count_it() {
    let s = served(SELF);
    let (_t, run) = live_run(&s.d, "The agent's own");
    let tok = token(&s, run);
    let hdr = [("x-mason-run-token", tok.as_str()), ("x-mason-as", "brian")];
    let body = json!({"project": "scratch", "title": "Filed by the agent", "body": "do it", "explored": true});
    let (code, out) = call(s.port, "POST", "/tasks", &hdr, &body);
    assert_eq!(code, 200, "{out}");
    let filed = TaskId(out["task"].as_u64().unwrap());
    let t = task_of(&s.d, filed);
    assert_eq!(t.trust, TrustSource::OwnerAgent);
    assert!(!t.explored, "an agent's `explored` is not honoured");
    // [self] max_open = 1 is now reached.
    let body = json!({"project": "scratch", "title": "A second one", "body": "do it"});
    let (code, out) = call(s.port, "POST", "/tasks", &hdr, &body);
    assert_eq!(code, 429, "{out}");
}

#[test]
fn the_owner_secret_approves() {
    let s = served(SELF);
    let target = file_task_as(
        &s.d,
        "Waits for the owner",
        "body",
        false,
        TrustSource::Owner,
        true,
    );
    assert_eq!(task_of(&s.d, target).state, State::Proposed);
    let hdr = [("x-mason-secret", s.secret.as_str())];
    let (code, out) = call(
        s.port,
        "POST",
        &format!("/tasks/{}/approve", target.0),
        &hdr,
        &json!({}),
    );
    assert_eq!(code, 200, "{out}");
    assert_ne!(task_of(&s.d, target).state, State::Proposed);
}

#[test]
fn a_token_of_another_run_a_tampered_one_or_a_finished_run_is_401() {
    let s = served(SELF);
    let (_t, run) = live_run(&s.d, "Live");
    let good = token(&s, run);
    let (code, _) = call(
        s.port,
        "GET",
        "/status",
        &[("x-mason-run-token", &good)],
        &json!(null),
    );
    assert_eq!(code, 200);
    let other = token(&s, run + 1000);
    let (code, _) = call(
        s.port,
        "GET",
        "/status",
        &[("x-mason-run-token", &other)],
        &json!(null),
    );
    assert_eq!(code, 401, "a run that does not exist");
    let mut bad = good.clone();
    bad.pop();
    bad.push(if good.ends_with('0') { '1' } else { '0' });
    let (code, _) = call(
        s.port,
        "GET",
        "/status",
        &[("x-mason-run-token", &bad)],
        &json!(null),
    );
    assert_eq!(code, 401, "a tampered tag");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_cannot_set_a_command_or_make_a_pairing_code() {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project("scratch", "true", "");
    let d = s.start_with(|c| c.owner_names = vec!["brian".into()]);
    for (name, role, tok) in [
        ("o", "owner", "owner-token"),
        ("v", "viewer", "viewer-token"),
    ] {
        let hash = mason_daemon::lan::sha256_hex(tok.as_bytes());
        d.store.create_device(name, role, &hash, 1).unwrap();
    }
    for tok in ["owner-token", "viewer-token"] {
        for (path, body) in [
            (
                "/projects/scratch/overrides",
                json!({"key": "command", "value": "touch x", "expires_in_s": 60}),
            ),
            ("/pair/codes", json!({"role": "viewer"})),
        ] {
            let req = axum::http::Request::builder()
                .method("POST")
                .uri(path)
                .header("content-type", "application/json")
                .header("authorization", format!("Bearer {tok}"))
                .header("x-mason-as", "brian")
                .body(axum::body::Body::from(body.to_string()))
                .unwrap();
            let resp = mason_daemon::lan::router(d.clone())
                .oneshot(req)
                .await
                .unwrap();
            assert_eq!(resp.status().as_u16(), 403, "{tok} {path}");
        }
    }
}

#[test]
fn a_websocket_opened_with_a_run_token_carries_the_agent_into_every_command() {
    let s = served(SELF);
    let (_t, run) = live_run(&s.d, "The agent's own");
    let target = file_task_as(
        &s.d,
        "Waits for the owner",
        "body",
        false,
        TrustSource::Owner,
        true,
    );
    let before = state_of(&s.d, target);
    let mut c = Client::connect_with_token(s.port, Encoding::Json, &token(&s, run)).unwrap();
    c.acting_as("brian");
    c.hello(0, true).unwrap();
    let cmd = Command {
        id: String::new(),
        body: Some(command::Body::Raw(Raw {
            method: "POST".into(),
            path: format!("/tasks/{}/approve", target.0),
            json: "{}".into(),
        })),
        actor: "brian".into(),
        reason: String::new(),
    };
    let (r, _) = c.command(cmd, Duration::from_secs(20)).unwrap();
    assert!(!r.ok, "the agent approved over the socket");
    assert_eq!(r.status, 403, "{}", r.error);
    assert_eq!(state_of(&s.d, target), before);
    c.close();
}

/// The LAN routes over plain TCP (the guard and the socket, without TLS), and two paired owner
/// devices: the port, and each device's id.
fn lan_served(d: &Arc<Daemon>) -> (u16, u64, u64) {
    let pair = |name: &str| {
        let hash = mason_daemon::lan::sha256_hex(name.as_bytes());
        d.store.create_device(name, "owner", &hash, 1).unwrap()
    };
    let ids = (pair("first-token"), pair("second-token"));
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    let app = mason_daemon::lan::router(d.clone());
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async move {
            let listener = tokio::net::TcpListener::from_std(listener).unwrap();
            let _ = axum::serve(listener, app).await;
        });
    });
    (port, ids.0, ids.1)
}

fn revoke(port: u16, id: u64) {
    let hdr = [("authorization", "Bearer second-token")];
    let path = format!("/devices/{id}/revoke");
    let (code, out) = call(port, "POST", &path, &hdr, &json!({}));
    assert_eq!(code, 200, "{out}");
}

/// Read until the daemon ends the connection; silence for 20 s is a failure.
fn closed(c: &mut Client) {
    while let Ok(m) = c.recv(Duration::from_secs(20)) {
        assert!(m.is_some(), "the connection stayed open");
    }
}

#[test]
fn a_device_revoked_before_its_first_message_is_disconnected() {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project("scratch", "true", "");
    let d = s.start_with(|c| c.owner_names = vec!["brian".into()]);
    let (port, first, second) = lan_served(&d);
    let mut told = Client::connect_as_device(port, Encoding::Json, "first-token").unwrap();
    revoke(port, first);
    assert!(
        told.hello(0, true).is_err(),
        "a revoked device was welcomed"
    );
    // The row alone decides too, with nothing announced.
    let mut silent = Client::connect_as_device(port, Encoding::Json, "second-token").unwrap();
    assert!(d.store.revoke_device(second, 2).unwrap());
    assert!(silent.hello(0, true).is_err(), "a revoked row was welcomed");
}

#[test]
fn a_device_revoked_during_a_session_is_disconnected() {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project("scratch", "true", "");
    let d = s.start_with(|c| c.owner_names = vec!["brian".into()]);
    let (port, first, _second) = lan_served(&d);
    let mut gone = Client::connect_as_device(port, Encoding::Json, "first-token").unwrap();
    let mut stays = Client::connect_as_device(port, Encoding::Json, "second-token").unwrap();
    gone.hello(0, true).unwrap();
    stays.hello(0, true).unwrap();
    revoke(port, first);
    closed(&mut gone);
    stays
        .send(&ClientMessage {
            body: Some(client_message::Body::Ping(Ping { nonce: 7 })),
        })
        .unwrap();
    loop {
        let m = stays.recv(Duration::from_secs(20)).unwrap();
        let m = m.expect("no answer on the other device's session");
        if matches!(m.body, Some(server_message::Body::Pong(_))) {
            break;
        }
    }
}
