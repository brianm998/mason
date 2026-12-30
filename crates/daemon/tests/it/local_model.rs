// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 1635: a task lands on a local model account whose endpoint is a loopback stand-in
//! server (Ollama's `/api/tags`), and the session was pointed at it; with nothing listening
//! the account is held as an outage and the task waits.

use crate::support::*;
use mason_core::*;
use serde_json::json;
use std::io::{Read, Write};
use std::net::TcpListener;

/// A stand-in Ollama on loopback: lists one model for every request.
fn stand_in(model: &'static str) -> (String, listener::Listener) {
    let (addr, server) = listener::Listener::start(move |connections| {
        for mut c in connections {
            let mut buf = [0u8; 2048];
            let _ = c.read(&mut buf);
            let _ = write!(
                c,
                "HTTP/1.0 200 OK\r\nContent-Type: application/json\r\n\r\n{{\"models\":[{{\"name\":\"{model}\"}}]}}"
            );
        }
    });
    (format!("http://{addr}"), server)
}

fn local_account(s: &Scratch, endpoint: &str) {
    std::fs::write(
        s.config_dir.join("providers.toml"),
        format!(
            "[provider.local]\nadapter = \"claude\"\nbilling = \"free\"\nserver = \"ollama\"\n\
             endpoint = \"{endpoint}\"\nmodel = \"qwen3-coder:30b\"\nco_author = \"Qwen3-Coder <noreply@qwen.ai>\"\n"
        ),
    )
    .unwrap();
    s.write_project("scratch", "test -f hello.txt", "account = \"local\"");
}

#[test]
fn a_task_lands_on_a_local_account_and_the_session_is_pointed_at_it() {
    let seen = tempfile::tempdir().unwrap();
    let out = seen.path().join("env.txt");
    let script = json!({"steps": {"explore": [explore_turn()], "develop": [[
        {"sh": format!(
            "printf '%s|%s|%s' \"$ANTHROPIC_BASE_URL\" \"$ANTHROPIC_AUTH_TOKEN\" \"$ANTHROPIC_API_KEY\" > {}",
            out.display())},
        {"sh": TASK_SCRIPT_COMMIT},
        {"call": {"tool": "submit_change", "args": {"summary": "added hello.txt", "head": "$HEAD"}}}
    ]]}});
    let s = Scratch::new("test -f hello.txt", script);
    let (url, _server) = stand_in("qwen3-coder:30b");
    // A `/v1` on the endpoint is not passed on.
    local_account(&s, &format!("{url}/v1"));
    let d = s.start();
    let t = file_task(&d, "Run on a local model");
    wait_state(&d, t, State::Landed, 90);
    let got = std::fs::read_to_string(&out).unwrap();
    assert_eq!(got, format!("{url}|mason-local|"));
    // The session was given the account's line, and the landed commit carries it.
    let credits = sh(
        &s.origin,
        &[
            "log",
            "--no-merges",
            "--format=%(trailers:key=Co-Authored-By,valueonly)",
            "main",
        ],
    );
    assert!(
        credits.contains("Qwen3-Coder <noreply@qwen.ai>"),
        "{credits}"
    );
}

#[test]
fn an_unreachable_local_server_holds_the_account_as_an_outage() {
    let s = Scratch::new("test -f hello.txt", happy_script());
    // A loopback port nobody listens on.
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    drop(l);
    local_account(&s, &url);
    let d = s.start();
    let t = file_task(&d, "Wait for the local model");
    wait_for("an outage hold on the local account", 60, || {
        mason_daemon::holds::hold_of(&d, "local").is_some_and(|h| h.kind == "outage")
    });
    assert_ne!(d.world().unwrap().tasks[&t].state, State::Landed);
}
