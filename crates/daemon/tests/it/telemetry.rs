// SPDX-License-Identifier: GPL-3.0-or-later

//! OpenTelemetry export (s1417): a scripted task against a fake collector on loopback.

use crate::support::*;
use mason_core::*;
use mason_daemon::config::parse_telemetry;
use mason_daemon::daemon::now_ms;
use mason_daemon::introspect::digest;
use mason_store::UsageRun;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::time::Duration;

type Requests = Arc<Mutex<Vec<(String, Value)>>>;

/// An OTLP/HTTP sink that keeps every `(path, body)` it is sent. Its thread ends with the test
/// process.
fn collector() -> (String, Requests) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let seen: Requests = Requests::default();
    let keep = seen.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut r = BufReader::new(stream.try_clone().unwrap());
            let (mut first, mut len) = (String::new(), 0usize);
            r.read_line(&mut first).unwrap();
            loop {
                let mut line = String::new();
                if r.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                    break;
                }
                if let Some((k, v)) = line.split_once(':') {
                    if k.eq_ignore_ascii_case("content-length") {
                        len = v.trim().parse().unwrap();
                    }
                }
            }
            let mut body = vec![0; len];
            r.read_exact(&mut body).unwrap();
            let path = first.split_whitespace().nth(1).unwrap_or("").to_string();
            keep.lock()
                .unwrap()
                .push((path, serde_json::from_slice(&body).unwrap()));
            let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n");
        }
    });
    (url, seen)
}

fn spans(seen: &Requests) -> Vec<Value> {
    seen.lock()
        .unwrap()
        .iter()
        .filter(|(p, _)| p == "/v1/traces")
        .flat_map(|(_, b)| {
            b["resourceSpans"][0]["scopeSpans"][0]["spans"]
                .as_array()
                .unwrap()
                .clone()
        })
        .collect()
}

fn metric_names(seen: &Requests) -> Vec<String> {
    seen.lock()
        .unwrap()
        .iter()
        .filter(|(p, _)| p == "/v1/metrics")
        .flat_map(|(_, b)| {
            b["resourceMetrics"][0]["scopeMetrics"][0]["metrics"]
                .as_array()
                .unwrap()
                .clone()
        })
        .map(|m| m["name"].as_str().unwrap().to_string())
        .collect()
}

fn attr<'a>(span: &'a Value, key: &str) -> Option<&'a str> {
    span["attributes"]
        .as_array()?
        .iter()
        .find(|a| a["key"] == key)
        .and_then(|a| {
            a["value"]["stringValue"]
                .as_str()
                .or_else(|| a["value"]["intValue"].as_str())
        })
}

/// A happy-path script whose developer writes down its environment, then waits until `go`
/// exists.
fn script(dir: &std::path::Path) -> Value {
    let (env, go) = (dir.join("agent-env"), dir.join("go"));
    let hold = format!(
        "env > '{0}.tmp' && mv '{0}.tmp' '{0}'; while [ ! -e '{1}' ]; do sleep 0.05; done",
        env.display(),
        go.display()
    );
    let mut develop = develop_turn().as_array().unwrap().clone();
    develop.insert(0, json!({"sh": hold}));
    json!({"steps": {"explore": [explore_turn()], "develop": [develop]}})
}

fn world() -> (Scratch, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let s = Scratch::new("true", script(dir.path()));
    (s, dir)
}

fn env_of(dir: &std::path::Path) -> Vec<(String, String)> {
    let path = dir.join("agent-env");
    wait_for("the developer to start", 60, || path.exists());
    std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

fn tokens_per_landed(d: &Arc<mason_daemon::Daemon>) -> Value {
    digest(d, None, 0, now_ms() + 60_000)["tokens_per_landed"].clone()
}

#[test]
fn a_task_exports_one_trace_and_its_agent_joins_it() {
    let (s, dir) = world();
    let (url, seen) = collector();
    let d = s.start_with(|c| {
        c.telemetry =
            parse_telemetry(&format!("[telemetry]\notlp_endpoint = \"{url}\"\n")).unwrap();
        c.telemetry.every = Duration::from_millis(50);
    });
    let t = file_task(&d, "traced");
    let env = env_of(dir.path());
    // A wait while the developer is at work.
    d.emit(EventKind::WaitStarted {
        task: t,
        on: "Waiting for the telemetry test".into(),
        class: Some("telemetry-test".into()),
    })
    .unwrap();
    d.emit(EventKind::WaitEnded { task: t }).unwrap();
    std::fs::write(dir.path().join("go"), "").unwrap();
    wait_state(&d, t, State::Landed, 120);
    let id = t.0.to_string();
    let mine = || -> Vec<Value> {
        spans(&seen)
            .into_iter()
            .filter(|v| attr(v, "mason.task") == Some(&id))
            .collect()
    };
    wait_for("the task span to arrive", 60, || {
        mine().iter().any(|v| attr(v, "mason.kind") == Some("task"))
    });

    let all = mine();
    let of = |kind: &str| -> Vec<&Value> {
        all.iter()
            .filter(|v| attr(v, "mason.kind") == Some(kind))
            .collect()
    };
    let (tasks, steps, waits) = (of("task"), of("step"), of("wait"));
    assert_eq!(tasks.len(), 1, "{all:#?}");
    let task = tasks[0];
    assert!(task.get("parentSpanId").is_none());
    assert_eq!(attr(task, "mason.outcome"), Some("landed"));
    assert!(
        all.iter().all(|v| v["traceId"] == task["traceId"]),
        "one trace: {all:#?}"
    );
    assert_eq!(steps.len(), steps_run(&d, t).len(), "{all:#?}");
    assert!(steps.iter().all(|v| v["parentSpanId"] == task["spanId"]));
    let develop = steps
        .iter()
        .find(|v| attr(v, "mason.category") == Some("developing"))
        .expect("a develop step span");
    let wait = waits
        .iter()
        .find(|v| attr(v, "mason.wait.class") == Some("telemetry-test"))
        .expect("the wait span");
    assert_eq!(wait["parentSpanId"], develop["spanId"]);
    assert_eq!(
        attr(wait, "mason.wait.on"),
        Some("Waiting for the telemetry test")
    );

    let get = |k: &str| env.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
    assert_eq!(get("CLAUDE_CODE_ENABLE_TELEMETRY"), Some("1"));
    assert_eq!(get("OTEL_EXPORTER_OTLP_ENDPOINT"), Some(url.as_str()));
    let parent = format!(
        "00-{}-{}-01",
        develop["traceId"].as_str().unwrap(),
        develop["spanId"].as_str().unwrap()
    );
    assert_eq!(get("TRACEPARENT"), Some(parent.as_str()));

    wait_for("the metrics to arrive", 60, || {
        let names = metric_names(&seen);
        ["mason.slots.used", "mason.wait.duration"]
            .iter()
            .all(|n| names.iter().any(|x| x == n))
    });
}

#[test]
fn without_an_endpoint_nothing_is_set_and_the_digest_counts_stored_tokens() {
    let (s, dir) = world();
    let d = s.start();
    assert_eq!(d.cfg.telemetry.otlp_endpoint, None);
    assert_eq!(tokens_per_landed(&d), Value::Null);
    let t = file_task(&d, "untraced");
    let env = env_of(dir.path());
    // Names the daemon would add. (`CLAUDE_CODE_*` settings of the daemon's own environment
    // pass through to agents as they always have.)
    let added: Vec<_> = env
        .iter()
        .filter(|(k, _)| {
            k.starts_with("OTEL_")
                || k == "TRACEPARENT" && std::env::var_os("TRACEPARENT").is_none()
                || k == "CLAUDE_CODE_ENABLE_TELEMETRY"
                    && std::env::var_os("CLAUDE_CODE_ENABLE_TELEMETRY").is_none()
        })
        .collect();
    assert!(added.is_empty(), "{added:?}");
    std::fs::write(dir.path().join("go"), "").unwrap();
    wait_state(&d, t, State::Landed, 120);

    d.store
        .record_usage_run(UsageRun {
            attempt: "an-earlier-attempt".into(),
            task: t.0,
            project: "scratch".into(),
            step: "develop".into(),
            input: Some(1_000),
            output: Some(200),
            cache_read: Some(77_777),
            // Long before any window a digest is asked for.
            at: 1,
            ..Default::default()
        })
        .unwrap();
    let rows = d.store.usage_runs_since(0).unwrap();
    let recorded: u64 = rows
        .iter()
        .filter(|r| r.task == t.0)
        .map(|r| r.input.unwrap_or(0) + r.output.unwrap_or(0))
        .sum();
    assert!(
        recorded > 1_200,
        "the sessions reported tokens too: {rows:?}"
    );
    assert_eq!(tokens_per_landed(&d), json!(recorded));
}
