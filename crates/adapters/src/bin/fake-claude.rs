// SPDX-License-Identifier: GPL-3.0-or-later

//! A scripted stand-in for the `claude` CLI. It reads a prompt on stdin,
//! plays one turn of the script named by `FAKE_CLAUDE_SCRIPT`, and prints
//! `stream-json` lines in the real CLI's format. Tool calls go to the contract
//! socket in `MASON_CONTRACT_SOCK`, exactly where the MCP bridge would send them.
//!
//! The script is `{"turns": [[action, ...], ...]}` or, to give each kind of
//! step its own, `{"steps": {"explore": [[...]], "develop": [[...]]}}` (the kind
//! comes from `MASON_STEP_KIND`). Invocation N, counted per step kind and
//! working directory in `<script>.<kind>.<dir hash>.count`, plays turn N, so a
//! resume plays the next turn. Actions:
//! `{"replay": "<fixture path>"}`, `{"delta": "..."}` (a `text_delta` stream event: text being
//! written, before the `say` that completes it), `{"init": "<session id>"}`, `{"say": "..."}`,
//! `{"call": {"tool": "...", "args": {...}}}`, `{"rate_limit": {...}}` (`"resets_in": N` sets every resetsAt to N seconds after emission; or with `"windows": {id: {utilization, resetsAt}}` for several),
//! `{"api_retry": {"attempt": 1, "status": 529}}`, `{"sleep_ms": 100}`,
//! `{"result": {"is_error": false, "text": "...", "api_error_status": null}}`,
//! `{"todo": [{"content": "...", "status": "pending|in_progress|completed"}, ...]}` (a
//! `TodoWrite` call), `{"write": {"file_path": "...", "content": "..."}}` (a `Write` call:
//! the `--settings` file's `PreToolUse` hooks are asked, and the file is written unless
//! one denies it), `{"tool": {"name": "Edit", "input": {...}}}` (a built-in tool call
//! that goes nowhere), `{"stderr": "..."}`, `{"exit": 1}` (die with no result) and
//! `{"sh": "..."}` (run a shell command in the working directory, so the
//! "agent" can really edit and commit; the prompt is in `$FAKE_PROMPT`). In a call's arguments the string
//! `"$HEAD"` is replaced by `git rev-parse HEAD`.
//! Commits made by `sh` are credited as the real CLI credits them (`attribution.commit`, else
//! its own line), unless the script has `"no_credit": true`.
//! A turn with no `result` or `exit` gets a normal successful result.

use mason_platform::net::UnixStream;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};

fn out(v: &Value) {
    let mut o = std::io::stdout().lock();
    let _ = writeln!(o, "{v}");
    let _ = o.flush();
}

/// One message as the CLI writes it with `--include-partial-messages`.
fn message(partial: bool, sid: &str, id: u32, content: Value) {
    let k = if id <= 2 { 1 } else { 0 };
    let usage_start = json!({"input_tokens": 2 * k, "cache_creation_input_tokens": 50 * k,
        "cache_read_input_tokens": 1000 * k, "output_tokens": k});
    // The real CLI writes `"type":"stream_event"` as the first key; `json!` sorts keys, so
    // the line is put together by hand to keep it first.
    let ev = |e: Value| {
        let rest = json!({"session_id": sid, "event": e}).to_string();
        let mut o = std::io::stdout().lock();
        let _ = writeln!(o, "{{\"type\":\"stream_event\",{}", &rest[1..]);
        let _ = o.flush();
    };
    if partial {
        ev(
            json!({"type": "message_start", "message": {"id": format!("msg_fake_{id}"),
            "type": "message", "role": "assistant", "content": [], "usage": usage_start}}),
        );
        ev(
            json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}}),
        );
        for _ in 0..3 {
            ev(
                json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "x"}}),
            );
        }
        ev(json!({"type": "content_block_stop", "index": 0}));
    }
    out(
        &json!({"type": "assistant", "session_id": sid, "message": {"role": "assistant",
        "content": content, "usage": usage_start}}),
    );
    if partial {
        ev(
            json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"},
            "usage": {"input_tokens": 2 * k, "cache_creation_input_tokens": 50 * k,
            "cache_read_input_tokens": 1000 * k, "output_tokens": 25 * k}}),
        );
        ev(json!({"type": "message_stop"}));
    }
}

/// `sh`, or Git Bash on Windows, where `sh` need not be on the step's PATH (decision 0261).
fn shell() -> std::path::PathBuf {
    mason_platform::shell::shell_program().unwrap_or_else(|_| "sh".into())
}

fn head() -> String {
    let o = std::process::Command::new("git")
        .args(["rev-parse", "HEAD"])
        .output();
    o.map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default()
}

fn subst(v: &Value) -> Value {
    match v {
        Value::String(s) if s == "$HEAD" => Value::String(head()),
        Value::Array(a) => Value::Array(a.iter().map(subst).collect()),
        Value::Object(o) => Value::Object(o.iter().map(|(k, v)| (k.clone(), subst(v))).collect()),
        other => other.clone(),
    }
}

/// Like the MCP bridge: ride out a controller that is briefly away.
fn connect() -> Result<UnixStream, String> {
    let sock = std::env::var("MASON_CONTRACT_SOCK").map_err(|e| e.to_string())?;
    let end = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        match UnixStream::connect(&sock) {
            Ok(s) => return Ok(s),
            Err(e) if std::time::Instant::now() >= end => return Err(format!("{sock}: {e}")),
            Err(_) => std::thread::sleep(std::time::Duration::from_millis(100)),
        }
    }
}

fn call(tool: &str, args: &Value) -> (bool, String) {
    let mut s = match connect() {
        Ok(s) => s,
        Err(why) => return (false, format!("contract unavailable: {why}")),
    };
    let _ = writeln!(
        s,
        "{}",
        json!({"tool": tool, "args": args, "token": std::env::var("MASON_CONTRACT_TOKEN").unwrap_or_default()})
    );
    let mut line = String::new();
    let _ = BufReader::new(s).read_line(&mut line);
    let v: Value = serde_json::from_str(&line).unwrap_or(json!({"ok": false, "text": "bad reply"}));
    (
        v["ok"].as_bool().unwrap_or(false),
        v["text"].as_str().unwrap_or_default().to_string(),
    )
}

/// What the `PreToolUse` hooks of the `--settings` file say about a tool call: each
/// matching command run in the shell with the call on its stdin, as the real CLI does.
fn hooks(args: &[String], input: &Value) -> Vec<Value> {
    let Some(settings) = args
        .iter()
        .position(|a| a == "--settings")
        .and_then(|i| args.get(i + 1))
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
    else {
        return vec![];
    };
    let tool = input["tool_name"].as_str().unwrap_or_default();
    let mut said = vec![];
    for entry in settings["hooks"]["PreToolUse"]
        .as_array()
        .into_iter()
        .flatten()
    {
        let matcher = entry["matcher"].as_str().unwrap_or_default();
        if !matcher.split('|').any(|m| m == tool) {
            continue;
        }
        for hook in entry["hooks"].as_array().into_iter().flatten() {
            let command = hook["command"].as_str().unwrap_or_default();
            let child = std::process::Command::new(shell())
                .args(["-c", command])
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .spawn();
            let Ok(mut child) = child else { continue };
            if let Some(mut stdin) = child.stdin.take() {
                let _ = write!(stdin, "{input}");
            }
            if let Some(v) = child
                .wait_with_output()
                .ok()
                .and_then(|o| serde_json::from_slice::<Value>(&o.stdout).ok())
            {
                said.push(v["hookSpecificOutput"].clone());
            }
        }
    }
    said
}

/// The skills of the plugin directories named on the command line.
fn plugin_skills(args: &[String]) -> Vec<String> {
    let mut found = vec![];
    for dir in args.windows(2).filter(|w| w[0] == "--plugin-dir") {
        let dir = std::path::Path::new(&dir[1]);
        let name = std::fs::read_to_string(dir.join(".claude-plugin/plugin.json"))
            .ok()
            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
            .and_then(|v| v["name"].as_str().map(String::from))
            .unwrap_or_default();
        for e in std::fs::read_dir(dir.join("skills"))
            .into_iter()
            .flatten()
            .flatten()
        {
            if e.path().join("SKILL.md").is_file() {
                found.push(format!("{name}:{}", e.file_name().to_string_lossy()));
            }
        }
    }
    found.sort();
    found
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let resume = args
        .iter()
        .position(|a| a == "--resume")
        .and_then(|i| args.get(i + 1))
        .cloned();
    let mut prompt = String::new();
    let _ = std::io::stdin().read_to_string(&mut prompt);

    let script_path = std::env::var("FAKE_CLAUDE_SCRIPT").expect("FAKE_CLAUDE_SCRIPT");
    // The arguments it was started with, one line per start, for tests.
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(format!("{script_path}.argv"))
    {
        let _ = writeln!(f, "{}", args[1..].join(" "));
    }
    let script: Value =
        serde_json::from_str(&std::fs::read_to_string(&script_path).expect("script"))
            .expect("json");
    let kind = std::env::var("MASON_STEP_KIND").unwrap_or_default();
    let cwd = std::env::current_dir()
        .map(|p| p.display().to_string())
        .unwrap_or_default();
    let h = cwd
        .bytes()
        .fold(0u64, |a, b| a.wrapping_mul(31).wrapping_add(u64::from(b)));
    let count_path = if script.get("steps").is_some() {
        format!("{script_path}.{kind}.{h:x}.count")
    } else {
        format!("{script_path}.count")
    };
    let n: usize = std::fs::read_to_string(&count_path)
        .ok()
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(0);
    let _ = std::fs::write(&count_path, (n + 1).to_string());
    let empty = vec![];
    let turns = if script.get("steps").is_some() {
        &script["steps"][kind.as_str()]
    } else {
        &script["turns"]
    };
    let turn = turns.get(n).and_then(Value::as_array).unwrap_or(&empty);

    // Like the real CLI, a commit is credited with `attribution.commit` of the settings, else
    // with a line of its own. `"no_credit": true` in the script: a model that signs nothing.
    let credit = (script["no_credit"] != json!(true)).then(|| {
        args.iter()
            .position(|a| a == "--settings")
            .and_then(|i| args.get(i + 1))
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
            .and_then(|v| v["attribution"]["commit"].as_str().map(String::from))
            .unwrap_or_else(|| "Co-Authored-By: Claude Fake <noreply@anthropic.com>".into())
    });

    let sid = resume.unwrap_or_else(|| "fake-claude-session".to_string());
    // Like the real CLI, report the model asked for (`--model`), else a stand-in.
    let reported = args
        .iter()
        .position(|a| a == "--model")
        .and_then(|i| args.get(i + 1))
        .cloned()
        .unwrap_or_else(|| "claude-fake".to_string());
    let mut inited = false;
    let mut finished = false;
    let mut calls = 0u32;
    let partial = args.iter().any(|a| a == "--include-partial-messages");
    let mut msgs = 0u32;
    // As the real CLI lists them: each skill of each `--plugin-dir`, `<plugin>:<name>`.
    let skills = plugin_skills(&args);
    let init = |sid: &str| {
        out(
            &json!({"type": "system", "subtype": "init", "cwd": "/scratch", "session_id": sid,
                    "skills": skills, "tools": [], "mcp_servers": [{"name": "mason", "status": "connected"}],
                    "model": reported, "permissionMode": "dontAsk", "claude_code_version": "0.0.0-fake"}),
        );
    };
    let linger = turn
        .iter()
        .find_map(|a| a.get("linger_after_result_ms").and_then(Value::as_u64));
    // `{"cost": {"usd": 6.0, "input": 1000, "output": 2000}}`: the figures this run's result
    // reports in place of the stand-ins (task 2182).
    let mut cost: Option<Value> = None;
    let figures = |cost: &Option<Value>, is_error: bool| {
        let c = cost.clone().unwrap_or(Value::Null);
        (
            c["usd"].as_f64().unwrap_or(0.001),
            c["input"].as_u64().unwrap_or(4),
            c["output"]
                .as_u64()
                .unwrap_or(if is_error { 0 } else { 50 }),
        )
    };
    for a in turn {
        if !inited
            && a.get("init").is_none()
            && a.get("replay").is_none()
            && a.get("exit").is_none()
        {
            init(&sid);
            inited = true;
        }
        if let Some(id) = a.get("init").and_then(Value::as_str) {
            init(id);
            inited = true;
        } else if let Some(path) = a.get("replay").and_then(Value::as_str) {
            for l in BufReader::new(std::fs::File::open(path).expect("fixture"))
                .lines()
                .map_while(Result::ok)
            {
                let mut m = std::io::stdout().lock();
                let _ = writeln!(m, "{l}");
            }
            inited = true;
            finished = true;
        } else if let Some(t) = a.get("delta").and_then(Value::as_str) {
            let rest = json!({"session_id": sid, "parent_tool_use_id": null, "event": {
                "type": "content_block_delta", "index": 0,
                "delta": {"type": "text_delta", "text": t}}})
            .to_string();
            let mut o = std::io::stdout().lock();
            let _ = writeln!(o, "{{\"type\":\"stream_event\",{}", &rest[1..]);
            let _ = o.flush();
        } else if let Some(t) = a.get("say").and_then(Value::as_str) {
            msgs += 1;
            message(partial, &sid, msgs, json!([{"type": "text", "text": t}]));
        } else if let Some(c) = a.get("call") {
            calls += 1;
            let tool = c["tool"].as_str().unwrap_or_default();
            let cargs = subst(&c["args"]);
            let tid = format!("toolu_fake_{calls}");
            msgs += 1;
            message(
                partial,
                &sid,
                msgs,
                json!([{"type": "tool_use", "id": tid, "name": format!("mcp__mason__{tool}"), "input": cargs}]),
            );
            let (ok, text) = call(tool, &cargs);
            out(
                &json!({"type": "user", "session_id": sid, "message": {"role": "user", "content": [
                {"tool_use_id": tid, "type": "tool_result", "is_error": !ok, "content": [{"type": "text", "text": text}]}]}}),
            );
        } else if let Some(items) = a.get("todo") {
            calls += 1;
            out(
                &json!({"type": "assistant", "session_id": sid, "message": {"role": "assistant",
                "content": [{"type": "tool_use", "id": format!("toolu_fake_{calls}"), "name": "TodoWrite",
                "input": {"todos": items}}]}}),
            );
        } else if let Some(t) = a.get("tool") {
            calls += 1;
            out(
                &json!({"type": "assistant", "session_id": sid, "message": {"role": "assistant",
                "content": [{"type": "tool_use", "id": format!("toolu_fake_{calls}"),
                "name": t["name"], "input": t["input"]}]}}),
            );
        } else if let Some(w) = a.get("write") {
            calls += 1;
            let tid = format!("toolu_fake_{calls}");
            let path = std::path::Path::new(&cwd).join(w["file_path"].as_str().unwrap_or_default());
            let content = w["content"].as_str().unwrap_or_default();
            let input = json!({"file_path": path.display().to_string(), "content": content});
            msgs += 1;
            message(
                partial,
                &sid,
                msgs,
                json!([{"type": "tool_use", "id": tid, "name": "Write", "input": input}]),
            );
            let said = hooks(
                &args,
                &json!({"hook_event_name": "PreToolUse", "tool_name": "Write", "cwd": cwd,
                    "tool_input": input}),
            );
            let denied = said.iter().find(|s| s["permissionDecision"] == "deny");
            let (ok, text) = match denied {
                Some(s) => (false, s["permissionDecisionReason"].clone()),
                None => {
                    if let Some(dir) = path.parent() {
                        let _ = std::fs::create_dir_all(dir);
                    }
                    let ok = std::fs::write(&path, content).is_ok();
                    let context: Vec<&str> = said
                        .iter()
                        .filter_map(|s| s["additionalContext"].as_str())
                        .collect();
                    (ok, json!(format!("written. {}", context.join(" "))))
                }
            };
            out(
                &json!({"type": "user", "session_id": sid, "message": {"role": "user", "content": [
                {"tool_use_id": tid, "type": "tool_result", "is_error": !ok, "content": [{"type": "text", "text": text}]}]}}),
            );
        } else if let Some(r) = a.get("rate_limit") {
            // `resets_in` (seconds) is relative to the moment of emission, so a loaded
            // machine cannot make the reset stale before the daemon reads it.
            let at = r.get("resets_in").and_then(Value::as_u64).map(|n| {
                n + std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0)
            });
            let mut windows = match r.get("windows") {
                // Several windows at once: {"five_hour": {"utilization": 0.8, "resetsAt": N}, ...}
                Some(w) => w.clone(),
                None => {
                    json!({r["window"].as_str().unwrap_or("five_hour"): {"utilization": r["utilization"]}})
                }
            };
            if let (Some(at), Some(m)) = (at, windows.as_object_mut()) {
                for w in m.values_mut() {
                    w["resetsAt"] = json!(at);
                }
            }
            out(
                &json!({"type": "rate_limit_event", "session_id": sid, "rate_limit_info": {
                "status": r["status"], "resetsAt": at.map(|a| json!(a)).unwrap_or_else(|| r["resetsAt"].clone()),
                "rateLimitType": r["window"], "unifiedWindows": windows}}),
            );
        } else if let Some(r) = a.get("api_retry") {
            out(
                &json!({"type": "system", "subtype": "api_retry", "session_id": sid, "attempt": r["attempt"],
                "max_retries": 10, "retry_delay_ms": 1, "error_status": r["status"], "error": "overloaded_error"}),
            );
        } else if let Some(cmd) = a.get("sh").and_then(Value::as_str) {
            // The prompt is handed to the command, so a scripted "agent" can read what
            // it was told (its reserved numbers, say) the way a real one would.
            let mut st = std::process::Command::new(shell());
            st.args(["-c", cmd]).env("FAKE_PROMPT", &prompt);
            if let Some(line) = &credit {
                mason_adapters::standin::sign_commits(&mut st, line);
            }
            let st = st.status();
            if !st.map(|s| s.success()).unwrap_or(false) {
                eprintln!("fake-claude: sh action failed: {cmd}");
            }
        } else if let Some(ms) = a.get("sleep_ms").and_then(Value::as_u64) {
            std::thread::sleep(std::time::Duration::from_millis(ms));
        } else if let Some(s) = a.get("stderr").and_then(Value::as_str) {
            eprintln!("{s}");
        } else if let Some(code) = a.get("exit").and_then(Value::as_i64) {
            std::process::exit(code as i32);
        } else if let Some(c) = a.get("cost") {
            cost = Some(c.clone());
        } else if let Some(r) = a.get("result") {
            let is_error = r["is_error"].as_bool().unwrap_or(false);
            // A refused session (login, limit, outage) produced no output.
            let (usd, input, output) = figures(&cost, is_error);
            out(
                &json!({"type": "result", "subtype": "success", "is_error": is_error, "duration_ms": 1,
                "num_turns": 1, "result": r["text"], "api_error_status": r["api_error_status"],
                "session_id": sid, "total_cost_usd": usd,
                "usage": {"input_tokens": input, "cache_creation_input_tokens": 100, "cache_read_input_tokens": 2000,
                    "output_tokens": output}}),
            );
            finished = true;
        }
    }
    if !finished {
        if !inited {
            init(&sid);
        }
        let (usd, input, output) = figures(&cost, false);
        out(
            &json!({"type": "result", "subtype": "success", "is_error": false, "duration_ms": 1, "num_turns": 1,
            "result": "done", "api_error_status": null, "session_id": sid, "total_cost_usd": usd,
            "usage": {"input_tokens": input, "cache_creation_input_tokens": 100, "cache_read_input_tokens": 2000, "output_tokens": output}}),
        );
    }
    if let Some(ms) = linger {
        std::thread::sleep(std::time::Duration::from_millis(ms));
    }
}
