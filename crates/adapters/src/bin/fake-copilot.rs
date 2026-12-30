// SPDX-License-Identifier: GPL-3.0-or-later

//! A scripted stand-in for the GitHub Copilot CLI, the counterpart of `fake-claude`.
//! It reads its prompt from `-p`, plays one turn of the script named by
//! `FAKE_COPILOT_SCRIPT` and prints `copilot --output-format json` events. Tool calls go to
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
//! The prompt is the argument of `-p`. Like the real CLI it loads GitHub's own MCP
//! server unless `--disable-builtin-mcps` is given, plus the servers of
//! `--additional-mcp-config @file`, and it adds the repository's when
//! `GITHUB_COPILOT_PROMPT_MODE_WORKSPACE_MCP` is set; the names it would have
//! loaded are written to `<script>.mcp`, one line per start, for tests.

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
    let _ = std::io::stdin().read_to_string(&mut String::new());

    let script_path = std::env::var("FAKE_COPILOT_SCRIPT").expect("FAKE_COPILOT_SCRIPT");
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(format!("{script_path}.argv"))
    {
        let _ = writeln!(f, "{}", args[1..].join(" "));
    }
    let mut servers: Vec<String> = vec![];
    if !args.iter().any(|a| a == "--disable-builtin-mcps") {
        servers.push("github-mcp-server".into());
    }
    if std::env::var_os("GITHUB_COPILOT_PROMPT_MODE_WORKSPACE_MCP").is_some() {
        servers.push("workspace".into());
    }
    if let Some(i) = args.iter().position(|a| a == "--additional-mcp-config") {
        let f = args
            .get(i + 1)
            .map(|a| a.trim_start_matches('@'))
            .unwrap_or_default();
        if let Some(v) = std::fs::read_to_string(f)
            .ok()
            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        {
            for k in v["mcpServers"]
                .as_object()
                .into_iter()
                .flat_map(|o| o.keys())
            {
                servers.push(k.clone());
            }
        }
    }
    servers.retain(|s| {
        !args
            .windows(2)
            .any(|w| w[0] == "--disable-mcp-server" && w[1] == *s)
    });
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(format!("{script_path}.mcp"))
    {
        let _ = writeln!(f, "{}", servers.join(","));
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

    let sid = "fake-copilot-session".to_string();
    let mut inited = false;
    let mut finished = false;
    let mut items = 0u32;
    let init = |sid: &str| {
        out(
            &json!({"type": "session.start", "data": {"sessionId": sid, "selectedModel": "fake-model"}}),
        );
    };
    let done_ok = || {
        out(
            &json!({"type": "result", "sessionId": "fake-copilot-session", "exitCode": 0,
            "usage": {"premiumRequests": 0}}),
        );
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
            out(&json!({"type": "assistant.message", "data": {"content": t}}));
        } else if let Some(c) = a.get("call") {
            items += 1;
            let tool = c["tool"].as_str().unwrap_or_default();
            let cargs = subst(&c["args"]);
            out(
                &json!({"type": "tool.execution_start", "data": {"toolCallId": format!("t{items}"),
                "toolName": tool, "mcpServerName": "mason", "arguments": cargs}}),
            );
            let (ok, _text) = call(tool, &cargs);
            out(&json!({"type": "tool.execution_complete",
                "data": {"toolCallId": format!("t{items}"), "success": ok}}));
        } else if let Some(r) = a.get("api_retry") {
            out(&json!({"type": "session.warning",
                "data": {"message": format!("Retrying... {}/5", r["attempt"])}}));
        } else if let Some(cmd) = a.get("sh").and_then(Value::as_str) {
            let mut st = std::process::Command::new("sh");
            st.args(["-c", cmd]);
            // A model that does what it is told signs with the line it was given.
            if let Some(line) = mason_adapters::standin::told_line(&args.join("\n")) {
                mason_adapters::standin::sign_commits(&mut st, &line);
            }
            let _ = st.status();
            items += 1;
            out(
                &json!({"type": "tool.execution_start", "data": {"toolCallId": format!("t{items}"),
                "toolName": "shell", "arguments": {"command": cmd}}}),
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
                out(&json!({"type": "session.error", "data": {"message": m}}));
                out(&json!({"type": "result", "exitCode": 1, "error": {"message": m}}));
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
