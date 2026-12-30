// SPDX-License-Identifier: GPL-3.0-or-later

//! A scripted stand-in for the `agy` CLI, the counterpart of `fake-claude`.
//! It reads a prompt on stdin, plays one turn of the script named by
//! `FAKE_AGY_SCRIPT` and prints `agy stream-json` events. Tool calls go to
//! the contract socket in `MASON_CONTRACT_SOCK`, where the MCP bridge would send
//! them. The script format is `fake-claude`'s (`{"turns": [[action, ...]]}` or
//! `{"steps": {"explore": [[...]]}}`, invocation N plays turn N), with these
//! actions: `{"replay": "<fixture>"}`, `{"say": "..."}`,
//! `{"call": {"tool": "...", "args": {...}}}`, `{"api_retry": {"attempt": 1}}`,
//! `{"sleep_ms": 100}`, `{"result": {"is_error": false, "text": "..."}}`,
//! `{"stderr": "..."}`, `{"exit": 1}` and `{"sh": "..."}` (run in the working
//! directory). `"$HEAD"` in call arguments becomes `git rev-parse HEAD`. A
//! turn with no `result` or `exit` gets a normal successful result. The model
//! and sandbox it was started with are logged to `<script>.argv` for tests.
//! `agy usage ...` prints the file named by `AGY_FAKE_USAGE` (exit 1 without one).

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
    // `agy usage ...`: the file named by AGY_FAKE_USAGE, or a failure when none is.
    if args.get(1).map(String::as_str) == Some("usage") {
        match std::env::var("AGY_FAKE_USAGE")
            .and_then(|p| std::fs::read_to_string(p).map_err(|_| std::env::VarError::NotPresent))
        {
            Ok(t) => print!("{t}"),
            Err(_) => std::process::exit(1),
        }
        return;
    }
    let mut prompt = String::new();
    let _ = std::io::stdin().read_to_string(&mut prompt);

    let script_path = std::env::var("FAKE_AGY_SCRIPT").expect("FAKE_AGY_SCRIPT");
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

    let sid = "fake-agy-session".to_string();
    let mut inited = false;
    let mut finished = false;
    let mut items = 0u32;
    let init = |sid: &str| {
        out(&json!({"type": "init", "session_id": sid, "model": "fake-gemini"}));
    };
    let done_ok = || {
        out(&json!({"type": "result", "status": "success",
            "stats": {"input_tokens": 120, "cached": 100, "output_tokens": 8}}));
    };
    for a in turn {
        if !inited && a.get("replay").is_none() && a.get("exit").is_none() {
            init(&sid);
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
            out(&json!({"type": "message", "role": "assistant", "content": t}));
        } else if let Some(c) = a.get("call") {
            items += 1;
            let tool = c["tool"].as_str().unwrap_or_default();
            let cargs = subst(&c["args"]);
            out(
                &json!({"type": "tool_use", "tool_name": format!("mcp_mason_{tool}"),
                "tool_id": format!("t{items}"), "parameters": cargs}),
            );
            let (ok, _text) = call(tool, &cargs);
            out(
                &json!({"type": "tool_result", "tool_id": format!("t{items}"),
                "status": if ok { "success" } else { "error" }}),
            );
        } else if let Some(r) = a.get("api_retry") {
            out(&json!({"type": "error", "severity": "warning",
                "message": format!("Retrying... {}/5", r["attempt"])}));
        } else if let Some(cmd) = a.get("sh").and_then(Value::as_str) {
            let mut st = std::process::Command::new("sh");
            st.args(["-c", cmd]);
            // A model that does what it is told signs with the line it was given.
            if let Some(line) = mason_adapters::standin::told_line(&prompt) {
                mason_adapters::standin::sign_commits(&mut st, &line);
            }
            let _ = st.status();
            items += 1;
            out(
                &json!({"type": "tool_use", "tool_name": "run_shell_command",
                "tool_id": format!("t{items}"), "parameters": {"command": cmd}}),
            );
        } else if let Some(ms) = a.get("sleep_ms").and_then(Value::as_u64) {
            std::thread::sleep(std::time::Duration::from_millis(ms));
        } else if let Some(s) = a.get("stderr").and_then(Value::as_str) {
            eprintln!("{s}");
        } else if let Some(code) = a.get("exit").and_then(Value::as_i64) {
            std::process::exit(code as i32);
        } else if let Some(r) = a.get("result") {
            if r["is_error"].as_bool().unwrap_or(false) {
                let m = r["text"].as_str().unwrap_or("the turn failed");
                out(&json!({"type": "error", "severity": "error", "message": m}));
                out(&json!({"type": "result", "status": "error", "error": {"message": m}}));
            } else {
                done_ok();
            }
            finished = true;
        }
    }
    if !finished {
        if !inited {
            init(&sid);
        }
        done_ok();
    }
}
