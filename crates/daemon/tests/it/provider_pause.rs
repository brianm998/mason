// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 1644: pause and resume a provider through the CLI and HTTP. A paused provider starts no
//! new session and shows `paused` (by whom, since, until); a running session finishes; a timed
//! pause ends by itself (the stored end is moved into the past, no waiting on a clock).

use crate::support::*;
use mason_core::{Activity, State, WaitReason};
use mason_daemon::holds;
use mason_daemon::views::Ctx;
use serde_json::{json, Value};
use std::io::{Read, Write};

fn http_post(sc: &Scratch, port: u16, path: &str, body: &str) -> String {
    let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    write!(
        s,
        "POST {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nx-mason-secret: {}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        owner_secret_in(&sc.data_dir),
        body.len()
    )
    .unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).unwrap();
    out
}

fn usage_of(s: &Scratch, name: &str) -> Value {
    let v: Value = serde_json::from_str(&s.mason_ok(&["usage", "--json"])).unwrap();
    v["providers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == name)
        .unwrap()
        .clone()
}

#[test]
fn the_cli_and_http_pause_and_resume_a_provider() {
    let s = Scratch::new("test -f hello.txt", happy_script());
    let mut m = s.masond(&[], &[]);
    s.wait_daemon(&mut m);
    let out = s.mason_ok(&["provider", "pause", "claude", "--reason", "maintenance"]);
    assert!(out.contains("Paused claude"), "{out}");
    let p = usage_of(&s, "claude");
    assert_eq!(p["availability"], "paused", "{p}");
    let why = p["availabilityReason"].as_str().unwrap_or_default();
    assert!(
        why.contains("paused by") && why.contains("since") && why.contains("maintenance"),
        "{p}"
    );
    let out = s.mason_ok(&["provider", "resume", "claude"]);
    assert!(out.contains("Resumed claude"), "{out}");
    assert_eq!(usage_of(&s, "claude")["availability"], "accepting");
    assert!(s
        .mason_ok(&["provider", "resume", "claude"])
        .contains("was not paused"));
    // The old spellings still work.
    s.mason_ok(&["account", "hold", "claude"]);
    assert_eq!(usage_of(&s, "claude")["availability"], "paused");
    s.mason_ok(&["account", "release", "claude"]);
    // HTTP.
    let info: Value =
        serde_json::from_str(&std::fs::read_to_string(s.data_dir.join("daemon.json")).unwrap())
            .unwrap();
    let port = info["port"].as_u64().unwrap() as u16;
    let r = http_post(
        &s,
        port,
        "/providers/claude/pause",
        &json!({"reason": "http"}).to_string(),
    );
    assert!(r.starts_with("HTTP/1.1 200"), "{r}");
    assert_eq!(usage_of(&s, "claude")["availability"], "paused");
    let r = http_post(&s, port, "/providers/claude/resume", "{}");
    assert!(r.contains("\"resumed\":true"), "{r}");
    let r = http_post(&s, port, "/providers/nope/pause", "{}");
    assert!(r.starts_with("HTTP/1.1 400"), "{r}");
}

#[test]
fn a_running_session_finishes_while_paused_and_a_timed_pause_ends_by_itself() {
    let s = Scratch::new("test -f hello.txt", happy_script());
    let go = s.script.parent().unwrap().join("go");
    let mut dev = develop_turn();
    dev.as_array_mut().unwrap().insert(
        0,
        json!({"sh": format!("while [ ! -f '{}' ]; do sleep 0.05; done", go.display())}),
    );
    std::fs::write(
        &s.script,
        json!({"steps": {"explore": [explore_turn()], "develop": [dev]}}).to_string(),
    )
    .unwrap();
    let d = s.start();
    let a = file_task(&d, "Running");
    wait_for("the develop session to start", 60, || {
        d.store.launches_for_task(a.0).unwrap().len() >= 2
    });
    holds::pause(&d, "claude", "ann", None, "").unwrap();
    std::fs::write(&go, "").unwrap();
    wait_state(&d, a, State::Landed, 120);
    // Nothing new starts while paused.
    let b = file_task(&d, "Waiting");
    wait_for("the task to say paused", 30, || {
        matches!(
            d.world().unwrap().tasks[&b].activity,
            Activity::Waiting(WaitReason::On(ref on)) if on.contains("paused")
        )
    });
    let before = d.store.launches_for_task(b.0).unwrap().len();
    assert_eq!(before, 0);
    holds::release(&d, "claude", "ann").unwrap();
    wait_state(&d, b, State::Landed, 120);
    // A timed pause: moved into the past, it is over without anyone resuming it.
    holds::pause(&d, "claude", "ann", Some(3600), "").unwrap();
    let mut h = holds::hold_of(&d, "claude").unwrap();
    assert!(h.until_ms.is_some());
    h.until_ms = Some(1);
    d.store.put_account_hold(h).unwrap();
    let w = d.world().unwrap();
    let v = Ctx::new(&d, &w).usage();
    let p = v.providers.iter().find(|p| p.name == "claude").unwrap();
    assert_eq!(p.availability, "accepting");
}
