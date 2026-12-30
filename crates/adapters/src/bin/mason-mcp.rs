// SPDX-License-Identifier: GPL-3.0-or-later

//! MCP stdio server exposing the step contract's tools to an agent CLI.
//!
//! Environment: `MASON_STEP_KIND` (explore|develop|review) picks the tools,
//! `MASON_CONTRACT_SOCK` is where calls are forwarded. If the controller is
//! briefly away (a daemon restart), calls retry for `MASON_BRIDGE_RETRY_SECS`
//! (default 30) before failing, so the agent is not disturbed. A `run_check`
//! whose controller goes away before answering is sent again once it is back
//! (a check has no effect of its own): a self-update must not cost the agent its
//! result. Every call carries a `call_id` and one whose controller went away before
//! answering is sent again with the same id: the controller continues a `run_check` by it
//! (#1051) and answers any other tool's replay with what it answered the first time,
//! without applying it again (#2087). While a takeover marker exists (the updater writes it
//! before `exec`, the new daemon removes it) a call waits up to 15 minutes for the controller.

use mason_adapter_api::contract::{tool_spec_for, StepKind};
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

/// A new id for a tool call: this process, the clock and a count.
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

/// How long a call waits for a controller while a takeover is in progress (or the marker
/// cannot be read): the controller socket can be away for minutes while recovered jobs return.
const TAKEOVER_WAIT: Duration = Duration::from_secs(15 * 60);

/// Is a masond takeover in progress? The updater writes a marker next to the sockets'
/// directory before it execs and the new daemon removes it once it serves. A marker that
/// cannot be read counts as present; a missing one does not.
fn takeover_marker(sock: &str) -> bool {
    let Some(p) = mason_adapter_api::contract::takeover_marker_for(std::path::Path::new(sock))
    else {
        return false;
    };
    match std::fs::metadata(&p) {
        Ok(_) => true,
        Err(e) => e.kind() != std::io::ErrorKind::NotFound,
    }
}

/// The time and the marker, injected so a test needs no real waiting.
struct Env<'a> {
    /// Time since the bridge's clock began.
    now: &'a dyn Fn() -> Duration,
    sleep: &'a dyn Fn(Duration),
    takeover: &'a dyn Fn() -> bool,
}

fn forward(
    sock: &str,
    tool: &str,
    args: &Value,
    retry: Duration,
) -> Result<(bool, String), String> {
    let t0 = Instant::now();
    forward_with(
        sock,
        tool,
        args,
        retry,
        &Env {
            now: &|| t0.elapsed(),
            sleep: &std::thread::sleep,
            takeover: &|| takeover_marker(sock),
        },
    )
}

/// The request line: the call, and the session's token the socket requires.
fn request(tool: &str, args: &Value, token: &str) -> Value {
    json!({"tool": tool, "args": args, "token": token})
}

fn forward_with(
    sock: &str,
    tool: &str,
    args: &Value,
    retry: Duration,
    env: &Env,
) -> Result<(bool, String), String> {
    // How long to keep trying, counted from `since`.
    let mut base = retry;
    let mut since = (env.now)();
    let began = since;
    loop {
        match UnixStream::connect(sock) {
            Ok(mut s) => {
                let mut req = request(
                    tool,
                    args,
                    &std::env::var("MASON_CONTRACT_TOKEN").unwrap_or_default(),
                );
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
                if read.is_err() || line.is_empty() {
                    // The controller went away mid-call; wait for it to come back and send
                    // the call again with the same id: it answers a call it has seen with
                    // what it answered, and applies one it has not as new.
                    base = if tool == "run_check" {
                        retry.max(CHECK_RECONNECT)
                    } else {
                        retry
                    };
                    since = (env.now)();
                    (env.sleep)(Duration::from_millis(200));
                    continue;
                }
                let v: Value =
                    serde_json::from_str(&line).map_err(|e| format!("bad reply: {e}"))?;
                return Ok((
                    v["ok"].as_bool().unwrap_or(false),
                    v["text"].as_str().unwrap_or_default().to_string(),
                ));
            }
            Err(e) => {
                let window = if (env.takeover)() {
                    base.max(TAKEOVER_WAIT)
                } else {
                    base
                };
                if (env.now)().saturating_sub(since) >= window {
                    UNAVAILABLE_CALLS.fetch_add(1, Ordering::SeqCst);
                    UNAVAILABLE_MS.fetch_add(
                        (env.now)().saturating_sub(began).as_millis() as u64,
                        Ordering::SeqCst,
                    );
                    return Err(format!("pipeline controller unavailable: {e}"));
                }
                (env.sleep)(Duration::from_millis(200));
            }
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
                    .map(|s| (s, s.tools()))
                    .into_iter()
                    .flat_map(|(s, tools)| tools.iter().map(move |t| (s, *t)))
                    .filter(|(_, t)| only.as_ref().is_none_or(|o| o.iter().any(|x| x == t)))
                    .filter_map(|(s, t)| {
                        tool_spec_for(s, t).map(|(d, schema)| json!({"name": t, "description": d, "inputSchema": schema}))
                    })
                    .collect();
                reply(json!({"tools": tools}));
            }
            Some("tools/call") => {
                let name = m["params"]["name"].as_str().unwrap_or_default();
                let mut args = m["params"].get("arguments").cloned().unwrap_or(json!({}));
                // One id for the call, kept across the replays `forward` makes, so that the
                // controller knows a replay for the same call and continues it (#1051).
                // Every tool carries one: the controller answers a replay of a call it has
                // answered with the same answer (#2087).
                if let Some(o) = args.as_object_mut() {
                    o.insert("call_id".into(), json!(call_id()));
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

#[cfg(test)]
mod tests {
    #[test]
    fn the_forwarded_line_carries_the_token() {
        let r = super::request("submit_plan", &serde_json::json!({"a": 1}), "r7.abc");
        assert_eq!(r["token"], "r7.abc");
        assert_eq!(r["tool"], "submit_plan");
    }

    use super::*;
    use std::cell::Cell;

    /// A clock that advances only when the bridge sleeps; nothing really waits.
    fn run(retry: u64, tool: &str, takeover: &dyn Fn() -> bool, limit: u64) -> (bool, u64) {
        let d = tempfile::tempdir().unwrap();
        let sock = d.path().join("none.sock").display().to_string();
        let t = Cell::new(0u64);
        let r = forward_with(
            &sock,
            tool,
            &json!({}),
            Duration::from_secs(retry),
            &Env {
                now: &|| Duration::from_millis(t.get()),
                sleep: &|x| {
                    t.set(t.get() + x.as_millis() as u64);
                    assert!(t.get() < limit * 1000, "still retrying at {limit} s");
                },
                takeover,
            },
        );
        (r.is_err(), t.get() / 1000)
    }

    #[test]
    fn without_a_takeover_the_old_window_applies() {
        let (gave_up, at) = run(30, "submit_change", &|| false, 40);
        assert!(gave_up);
        assert!((30..40).contains(&at), "{at}");
    }

    #[test]
    fn during_a_takeover_every_tool_waits_past_30_and_180_seconds() {
        for tool in ["submit_change", "ask", "run_check"] {
            let (gave_up, at) = run(30, tool, &|| true, 2000);
            assert!(gave_up);
            assert!(at >= 900, "{tool}: {at}");
        }
    }

    #[test]
    fn a_takeover_that_ends_falls_back_to_the_old_window() {
        let n = Cell::new(0);
        let marker = || {
            n.set(n.get() + 1);
            n.get() < 300
        };
        let (gave_up, at) = run(30, "submit_change", &marker, 2000);
        assert!(gave_up);
        assert!(at >= 30, "{at}");
    }
}
