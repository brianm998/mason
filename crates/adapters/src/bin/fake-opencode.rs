// SPDX-License-Identifier: GPL-3.0-or-later

//! A scripted stand-in for the `opencode` CLI, the counterpart of `fake-claude`.
//! It reads a prompt on stdin, plays one turn of the script named by
//! `FAKE_OPENCODE_SCRIPT` and prints `opencode run --format json` events. Tool calls go to
//! the contract socket in `MASON_CONTRACT_SOCK`, where the MCP bridge would send
//! them. The script format is `fake-claude`'s (`{"turns": [[action, ...]]}` or
//! `{"steps": {"explore": [[...]]}}`, invocation N plays turn N), with these
//! actions: `{"replay": "<fixture>"}`, `{"say": "..."}`,
//! `{"call": {"tool": "...", "args": {...}}}`, `{"api_retry": {"attempt": 1}}`,
//! `{"sleep_ms": 100}`, `{"result": {"is_error": false, "text": "..."}}`,
//! `{"stderr": "..."}`, `{"exit": 1}` and `{"sh": "..."}` (run in the working
//! directory), `{"http_error": {"status": 429, "message": "...", "headers": {...}}}`.
//! `--version` prints `FAKE_OPENCODE_VERSION` (default `1.0.0`). `"$HEAD"` in call arguments becomes `git rev-parse HEAD`. A
//! turn with no `result` or `exit` gets a normal successful result. The model
//! and sandbox it was started with are logged to `<script>.argv` for tests.

use mason_platform::net::UnixStream;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};

fn out(v: &Value) {
    let mut o = std::io::stdout().lock();
    let _ = writeln!(o, "{v}");
    let _ = o.flush();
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

fn connect() -> Option<UnixStream> {
    let sock = std::env::var("MASON_CONTRACT_SOCK").ok()?;
    let end = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        match UnixStream::connect(&sock) {
            Ok(s) => return Some(s),
            Err(_) if std::time::Instant::now() >= end => return None,
            Err(_) => std::thread::sleep(std::time::Duration::from_millis(100)),
        }
    }
}

fn call(tool: &str, args: &Value) -> (bool, String) {
    let Some(mut s) = connect() else {
        return (false, "contract unavailable".into());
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

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("--version") {
        println!(
            "{}",
            std::env::var("FAKE_OPENCODE_VERSION").unwrap_or_else(|_| "1.0.0".into())
        );
        return;
    }
    let resume = args
        .iter()
        .position(|a| a == "--session")
        .and_then(|i| args.get(i + 1))
        .cloned();
    let mut prompt = String::new();
    let _ = std::io::stdin().read_to_string(&mut prompt);

    let script_path = std::env::var("FAKE_OPENCODE_SCRIPT").expect("FAKE_OPENCODE_SCRIPT");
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
    let by_step = script.get("steps").is_some();
    let count_path = if by_step {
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
    let turns = if by_step {
        &script["steps"][kind.as_str()]
    } else {
        &script["turns"]
    };
    let turn = turns.get(n).and_then(Value::as_array).unwrap_or(&empty);

    let sid = resume.unwrap_or_else(|| "ses_fake_opencode".to_string());
    let mut inited = false;
    let mut finished = false;
    let sid2 = sid.clone();
    let ev = move |v: Value| {
        let mut v = v;
        v["sessionID"] = json!(sid2);
        out(&v);
    };
    let init = || ev(json!({"type": "step_start", "part": {"type": "step-start"}}));
    let done_ok = || {
        ev(
            json!({"type": "step_finish", "part": {"type": "step-finish", "reason": "stop",
            "cost": 0, "tokens": {"input": 120, "output": 8, "reasoning": 0,
            "cache": {"read": 100, "write": 0}}}}),
        );
    };
    for a in turn {
        if !inited && a.get("replay").is_none() && a.get("exit").is_none() {
            init();
            inited = true;
        }
        if let Some(path) = a.get("replay").and_then(Value::as_str) {
            for l in BufReader::new(std::fs::File::open(path).expect("fixture"))
                .lines()
                .map_while(Result::ok)
            {
                let mut m = std::io::stdout().lock();
                let _ = writeln!(m, "{l}");
            }
            inited = true;
            finished = true;
        } else if let Some(t) = a.get("say").and_then(Value::as_str) {
            ev(json!({"type": "text", "part": {"type": "text", "text": t}}));
        } else if let Some(c) = a.get("call") {
            let tool = c["tool"].as_str().unwrap_or_default();
            let cargs = subst(&c["args"]);
            let (ok, _text) = call(tool, &cargs);
            ev(json!({"type": "tool_use", "part": {"type": "tool",
                "tool": format!("mason_{tool}"),
                "state": {"status": if ok { "completed" } else { "error" }, "input": cargs}}}));
        } else if let Some(r) = a.get("api_retry") {
            let _ = r;
        } else if let Some(cmd) = a.get("sh").and_then(Value::as_str) {
            let mut st = std::process::Command::new("sh");
            st.args(["-c", cmd]);
            // A model that does what it is told signs with the line it was given.
            if let Some(line) = mason_adapters::standin::told_line(&prompt) {
                mason_adapters::standin::sign_commits(&mut st, &line);
            }
            let st = st.status();
            ev(
                json!({"type": "tool_use", "part": {"type": "tool", "tool": "bash",
                "state": {"status": "completed", "input": {"command": cmd},
                "metadata": {"exit": st.as_ref().map_or(-1, |s| s.code().unwrap_or(-1))}}}}),
            );
        } else if let Some(ms) = a.get("sleep_ms").and_then(Value::as_u64) {
            std::thread::sleep(std::time::Duration::from_millis(ms));
        } else if let Some(s) = a.get("stderr").and_then(Value::as_str) {
            eprintln!("{s}");
        } else if let Some(code) = a.get("exit").and_then(Value::as_i64) {
            std::process::exit(code as i32);
        } else if let Some(h) = a.get("http_error") {
            ev(
                json!({"type": "error", "error": {"name": "APIError", "data": {
                "message": h["message"], "statusCode": h["status"],
                "responseHeaders": h.get("headers").cloned().unwrap_or(json!({}))}}}),
            );
            finished = true;
        } else if let Some(r) = a.get("result") {
            if r["is_error"].as_bool().unwrap_or(false) {
                let m = r["text"].as_str().unwrap_or("the turn failed");
                ev(json!({"type": "error", "error": {"name": "UnknownError",
                    "data": {"message": m}}}));
            } else {
                done_ok();
            }
            finished = true;
        }
    }
    if !finished {
        if !inited {
            init();
        }
        done_ok();
    }
}
