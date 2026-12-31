// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 4743: a local model account lists no subscription windows, and `GET /providers/live`
//! says what its server does. The servers are loopback stand-ins.

use crate::support::*;
use mason_daemon::Daemon;
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::Arc;

fn get(d: &Arc<Daemon>, path: &str) -> Value {
    let d = d.clone();
    let path = path.to_string();
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async move {
            use tower::ServiceExt;
            let req = axum::http::Request::builder()
                .uri(path)
                .body(axum::body::Body::empty())
                .unwrap();
            let resp = mason_daemon::http::api_router(d)
                .oneshot(req)
                .await
                .unwrap();
            assert_eq!(resp.status().as_u16(), 200);
            let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
                .await
                .unwrap();
            serde_json::from_slice(&bytes).unwrap()
        })
}

/// A stand-in oMLX (and, for `/slots`, llama.cpp) server that lists the model `m` and has one request running.
fn omlx() -> (String, u16, listener::Listener) {
    let (addr, server) = listener::Listener::start(move |connections| {
        for mut c in connections {
            let mut buf = [0u8; 2048];
            let n = c.read(&mut buf).unwrap_or(0);
            let head = String::from_utf8_lossy(&buf[..n]).into_owned();
            let body = match head.split_whitespace().nth(1).unwrap_or("") {
                "/v1/models" => json!({"data": [{"id": "m"}]}),
                "/api/status" => json!({"active_requests": 1, "waiting_requests": 0,
                    "model_memory_used": 59, "model_memory_max": 100,
                    "avg_generation_tps": 58.0, "uptime_seconds": 12}),
                "/v1/models/status" => json!({"models": [{"id": "m", "loaded": true}]}),
                "/health" => json!({"pid": std::process::id()}),
                // What a llama.cpp server says, for the account on a node.
                "/slots" => json!([{"is_processing": true}]),
                _ => json!({}),
            };
            let _ = write!(
                c,
                "HTTP/1.0 200 OK\r\nContent-Type: application/json\r\n\r\n{body}"
            );
        }
    });
    (format!("http://{addr}"), addr.port(), server)
}

fn start(providers: &str, daemon_toml: &str) -> (Scratch, Arc<Daemon>) {
    let s = Scratch::new("test -f hello.txt", happy_script());
    std::fs::write(s.config_dir.join("providers.toml"), providers).unwrap();
    if !daemon_toml.is_empty() {
        std::fs::write(s.config_dir.join("daemon.toml"), daemon_toml).unwrap();
    }
    s.write_project("scratch", "test -f hello.txt", "");
    let d = s.start();
    (s, d)
}

fn local(endpoint: &str) -> String {
    format!(
        "[provider.local]\nadapter = \"claude\"\nbilling = \"free\"\nserver = \"openai\"\n\
         endpoint = \"{endpoint}\"\nmodel = \"m\"\n"
    )
}

/// The account's row of the live view, once `ready` holds for it.
fn live_row(d: &Arc<Daemon>, ready: impl Fn(&Value) -> bool) -> Value {
    let mut row = Value::Null;
    wait_for("the live figures of the local account", 60, || {
        row = get(d, "/providers/live")["providers"][0].clone();
        let done = !row.is_null() && ready(&row);
        if !done {
            // In the output of a wait that gives up.
            println!("live row: {row}");
        }
        done
    });
    row
}

#[test]
fn a_local_account_lists_no_subscription_windows() {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let gone = format!("http://{}", l.local_addr().unwrap());
    drop(l);
    let plain = "[provider.plan]\nadapter = \"claude\"\nbilling = \"subscription\"\n";
    let (_s, d) = start(&format!("{}{plain}", local(&gone)), "");
    let v = get(&d, "/providers");
    let windows = |name: &str| {
        v["providers"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["name"] == name)
            .unwrap()["windows"]
            .as_array()
            .map_or(0, Vec::len)
    };
    assert_eq!(windows("local"), 0, "{v}");
    // A subscription still lists what it will report.
    assert!(windows("plan") > 0, "{v}");
}

#[test]
fn the_live_view_reports_a_running_server() {
    let (url, _port, _server) = omlx();
    let (_s, d) = start(&local(&url), "");
    let row = live_row(&d, |r| r["up"] == true);
    assert_eq!(row["name"], "local");
    assert_eq!(row["modelLoaded"], true, "{row}");
    assert_eq!(row["requestsRunning"], 1);
    assert_eq!(row["hasRequestsWaiting"], true);
    assert_eq!(row["memoryMaxBytes"], "100");
    assert_eq!(row["generationTps"], 58.0);
    // Nothing the server did not say.
    assert!(row["hasPromptTps"].is_null(), "{row}");
    assert!(row["hasCacheShare"].is_null(), "{row}");
    // The stand-in's process is this one.
    if cfg!(unix) {
        assert_eq!(row["hasProcessMemory"], true, "{row}");
    }
}

#[test]
fn a_stopped_server_is_down_with_the_reason() {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let gone = format!("http://{}", l.local_addr().unwrap());
    drop(l);
    let (_s, d) = start(&local(&gone), "");
    let row = live_row(&d, |_| true);
    assert!(row["up"].is_null(), "{row}");
    let why = row["downReason"].as_str().unwrap();
    assert!(why.contains("not available"), "{why}");
    assert!(row["hasRequestsRunning"].is_null(), "{row}");
}

#[test]
fn a_remote_server_has_no_process_figures() {
    let (_url, port, _server) = omlx();
    // A node's server is not measured from here, whatever its address (loopback in a test).
    let (_s, d) = start(
        "[provider.hosted]\nadapter = \"claude\"\nbilling = \"free\"\nnode = \"studio\"\n",
        &format!("[nodes.studio.llm]\nserver = \"llamacpp\"\nport = {port}\nmodel = \"m\"\n"),
    );
    d.store
        .put_node(
            &mason_store::NodeRow {
                nid: "n1".into(),
                name: "studio".into(),
                host: "127.0.0.1".into(),
                port: 1,
                fingerprint: "f".into(),
                paired_at: 0,
            },
            false,
        )
        .unwrap();
    let row = live_row(&d, |r| r["up"] == true);
    assert_eq!(row["requestsRunning"], 1);
    assert_eq!(
        row["notMeasuredReason"],
        "on studio, not measured from here"
    );
    for k in ["hasCpu", "hasGpu", "hasProcessMemory", "hasMachineGpu"] {
        assert!(row[k].is_null(), "{k}: {row}");
    }
}
