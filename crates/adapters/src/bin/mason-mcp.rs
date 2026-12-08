// SPDX-License-Identifier: GPL-3.0-or-later

//! MCP stdio server exposing the step contract's tools to an agent CLI.
//!
//! Environment: `MASON_STEP_KIND` (explore|develop|review) picks the tools,
//! `MASON_CONTRACT_SOCK` is where calls are forwarded. If the controller is
//! briefly away (a daemon restart), calls retry for `MASON_BRIDGE_RETRY_SECS`
//! (default 30) before failing, so the agent is not disturbed. A `run_check`
//! whose controller goes away before answering is sent again once it is back
//! (a check has no effect of its own): a self-update must not cost the agent its
//! result. The replay carries the same `call_id`, so the controller continues the call
//! (no new fold, finished suites kept) instead of starting another.

use mason_adapter_api::contract::{tool_spec, StepKind};
use mason_platform::net::UnixStream;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// Calls answered `pipeline controller unavailable` since the controller was last reached, and
/// how long they waited for it, in ms: sent with the next call that connects (#2088).
static UNAVAILABLE_CALLS: AtomicU64 = AtomicU64::new(0);
static UNAVAILABLE_MS: AtomicU64 = AtomicU64::new(0);

/// How long a `run_check` waits for a controller that went away mid-check.
const CHECK_RECONNECT: Duration = Duration::from_secs(180);

/// A new id for a `run_check` call: this process, the clock and a count.
fn call_id() -> String {
    static N: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    format!(
        "{}-{nanos:x}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    )
}

fn send(v: &Value) {
    let mut o = std::io::stdout().lock();
    let _ = writeln!(o, "{v}");
    let _ = o.flush();
}

fn forward(
    sock: &str,
    tool: &str,
    args: &Value,
    retry: Duration,
) -> Result<(bool, String), String> {
    let mut end = Instant::now() + retry;
    let began = Instant::now();
    loop {
        match UnixStream::connect(sock) {
            Ok(mut s) => {
                let mut req = json!({"tool": tool, "args": args});
                // Calls that found the controller away are reported with the next one that
                // reaches it, so a takeover's cost can count them (#2088).
                let (calls, down_ms) = (
                    UNAVAILABLE_CALLS.swap(0, Ordering::SeqCst),
                    UNAVAILABLE_MS.swap(0, Ordering::SeqCst),
                );
                if calls > 0 {
                    req["unavailable"] = json!({"calls": calls, "down_ms": down_ms});
                }
                writeln!(s, "{req}").map_err(|e| e.to_string())?;
                let mut line = String::new();
                let read = BufReader::new(s).read_line(&mut line);
                if tool == "run_check" && (read.is_err() || line.is_empty()) {
                    // The controller went away mid-check; wait for it to come back.
                    end = Instant::now() + retry.max(CHECK_RECONNECT);
                    std::thread::sleep(Duration::from_millis(200));
                    continue;
                }
                read.map_err(|e| e.to_string())?;
                let v: Value =
                    serde_json::from_str(&line).map_err(|e| format!("bad reply: {e}"))?;
                return Ok((
                    v["ok"].as_bool().unwrap_or(false),
                    v["text"].as_str().unwrap_or_default().to_string(),
                ));
            }
            Err(e) if Instant::now() >= end => {
                UNAVAILABLE_CALLS.fetch_add(1, Ordering::SeqCst);
                UNAVAILABLE_MS.fetch_add(began.elapsed().as_millis() as u64, Ordering::SeqCst);
                return Err(format!("pipeline controller unavailable: {e}"));
            }
            Err(_) => std::thread::sleep(Duration::from_millis(200)),
        }
    }
}

fn main() {
    let step = std::env::var("MASON_STEP_KIND")
        .ok()
        .and_then(|s| StepKind::from_name(&s));
    let sock = std::env::var("MASON_CONTRACT_SOCK").unwrap_or_default();
    // A definition may narrow the step's tools.
    let only: Option<Vec<String>> = std::env::var("MASON_TOOLS")
        .ok()
        .map(|s| s.split(',').map(String::from).collect());
    let retry = Duration::from_secs(
        std::env::var("MASON_BRIDGE_RETRY_SECS")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(30),
    );
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        let Ok(m) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let id = m.get("id").cloned();
        let reply = |result: Value| {
            if let Some(id) = &id {
                send(&json!({"jsonrpc": "2.0", "id": id, "result": result}));
            }
        };
        match m["method"].as_str() {
            Some("initialize") => reply(json!({
                "protocolVersion": m["params"]["protocolVersion"],
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "mason", "version": env!("CARGO_PKG_VERSION")}
            })),
            Some("tools/list") => {
                let tools: Vec<Value> = step
                    .map(|s| s.tools().to_vec())
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|t| only.as_ref().is_none_or(|o| o.iter().any(|x| x == t)))
                    .filter_map(|t| {
                        tool_spec(t).map(|(d, schema)| json!({"name": t, "description": d, "inputSchema": schema}))
                    })
                    .collect();
                reply(json!({"tools": tools}));
            }
            Some("tools/call") => {
                let name = m["params"]["name"].as_str().unwrap_or_default();
                let mut args = m["params"].get("arguments").cloned().unwrap_or(json!({}));
                // One id for the call, kept across the replays `forward` makes, so that the
                // controller knows a replay for the same call and continues it (#1051).
                if name == "run_check" {
                    if let Some(o) = args.as_object_mut() {
                        o.insert("call_id".into(), json!(call_id()));
                    }
                }
                let (ok, text) = match forward(&sock, name, &args, retry) {
                    Ok(r) => r,
                    Err(e) => (false, e),
                };
                reply(json!({"content": [{"type": "text", "text": text}], "isError": !ok}));
            }
            Some("ping") => reply(json!({})),
            Some(_) => {
                if let Some(id) = &id {
                    send(
                        &json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": "no such method"}}),
                    );
                }
            }
            None => {}
        }
    }
}
