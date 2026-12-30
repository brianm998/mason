// SPDX-License-Identifier: GPL-3.0-or-later

//! The opencode adapter (task 1637): one CLI in front of many backends (opencode's own Zen
//! models, OpenRouter's free models, Groq's free tier, local Ollama, any paid API). Each is a
//! provider account that names a model as `provider/model`.
//!
//! It runs `opencode run --format json`, hands the CLI the step contract as the only MCP server
//! (through `OPENCODE_CONFIG_CONTENT`, and an empty `XDG_CONFIG_HOME` so the owner's own global
//! config and its other MCP servers do not load; the login lives in the data directory and stays
//! reachable), and turns its JSON lines into [`AgentEvent`]s.
//!
//! The event shapes and flags below are written from memory of opencode 1.x, not captured from
//! the real CLI: none was installed where this was built, so the parser is checked against
//! fixtures in that shape (docs/stages/s1638.md says so). `mason provider test` on a real
//! account records a real stream to replace them. A version whose major number is not 1 is
//! refused, because the flags differ in 2.x and were not verified.

use crate::claude::{
    clip, launch_process, num, sanitized_env_for, AgentCommand, Dialect, ParseState, ResultInfo,
};
use mason_adapter_api::{
    netguard, AdapterError, AgentAdapter, AgentCaps, AgentEvent, BillingKind, Blocked, BlockedWhy,
    SessionHandle, SessionSpec, TokenReport, UsageModel, UsageSnapshot,
};
use serde_json::{json, Value};
use std::path::PathBuf;

/// The variables the CLI may see besides the common ones: its own settings and the backends'
/// keys. Credentials stay in opencode's login (`opencode auth login`); a key in the daemon's
/// environment is passed on only because the owner put it there.
const PREFIXES: &[&str] = &[
    "LC_",
    "OPENCODE_",
    "OPENROUTER_",
    "GROQ_",
    "OPENAI_",
    "XDG_DATA_HOME",
];

/// The reasoning variants `--variant` takes on the models that have them.
pub const EFFORT_LEVELS: [&str; 3] = ["low", "medium", "high"];

/// The CLI major version this adapter's flags were written for.
pub const SUPPORTED_MAJOR: u64 = 1;

#[derive(Clone, Debug)]
pub struct OpencodeAdapter {
    /// The `opencode` executable (or a scripted stand-in).
    pub bin: PathBuf,
    /// The MCP bridge executable that exposes the step contract.
    pub mcp_bin: PathBuf,
    pub state_dir: PathBuf,
    pub parent_env: Option<Vec<(String, String)>>,
    pub host: Option<crate::hosted::HostLaunch>,
    pub sandbox: Option<crate::sandbox::SandboxPolicy>,
    pub egress: Option<std::sync::Arc<crate::egress::Proxy>>,
    /// Skip the `--version` check (tests that never start a process).
    pub skip_version_check: bool,
    /// How a session that may write signs its commits (task 4741).
    pub signing: mason_adapter_api::credit::Signing,
}

impl OpencodeAdapter {
    pub fn new(
        bin: impl Into<PathBuf>,
        mcp_bin: impl Into<PathBuf>,
        state_dir: impl Into<PathBuf>,
    ) -> Self {
        OpencodeAdapter {
            bin: bin.into(),
            mcp_bin: mcp_bin.into(),
            state_dir: state_dir.into(),
            parent_env: None,
            host: None,
            sandbox: None,
            egress: None,
            skip_version_check: false,
            signing: Default::default(),
        }
    }

    pub fn with_host(mut self, h: crate::hosted::HostLaunch) -> Self {
        self.host = Some(h);
        self
    }

    /// Refuse a CLI whose version this adapter's flags were not written for.
    fn check_version(&self) -> Result<(), AdapterError> {
        if self.skip_version_check {
            return Ok(());
        }
        let path = std::env::var_os("PATH").unwrap_or_default();
        let out = std::process::Command::new(&self.bin)
            .arg("--version")
            .env_clear()
            .env("PATH", path)
            .envs(mason_platform::process::coverage_profile(&|k| {
                std::env::var(k).ok()
            }))
            .output()
            .map_err(AdapterError::Spawn)?;
        let text = String::from_utf8_lossy(&out.stdout).to_string();
        version_ok(&text)
    }

    pub fn build_command(
        &self,
        spec: &SessionSpec,
        resume: Option<(&str, &str)>,
    ) -> Result<AgentCommand, AdapterError> {
        let parent = self
            .parent_env
            .clone()
            .unwrap_or_else(|| std::env::vars().collect());
        let sock = spec.contract.as_ref().and_then(|c| c.sock());
        let mut env = sanitized_env_for(spec, parent, sock.as_deref(), PREFIXES);
        let base_url = env
            .iter()
            .find(|(k, _)| k == "OPENCODE_BASE_URL")
            .map(|(_, v)| v.as_str());
        netguard::check_endpoint("OPENCODE_BASE_URL", base_url)?;

        let mut menv = serde_json::Map::new();
        menv.insert("MASON_STEP_KIND".into(), json!(spec.step.name()));
        if let Some(t) = &spec.tools {
            menv.insert("MASON_TOOLS".into(), json!(t.join(",")));
        }
        if let Some(s) = &sock {
            menv.insert("MASON_CONTRACT_SOCK".into(), json!(s.display().to_string()));
            if let Some(t) = spec.contract.as_ref().and_then(|c| c.token()) {
                menv.insert("MASON_CONTRACT_TOKEN".into(), json!(t));
            }
        }
        // Read-only steps may read and search but never edit or run commands. The others may
        // edit and run commands inside the worktree (the sandbox bounds them). Nothing may ask,
        // since nobody is there to answer, and nothing fetches from the web.
        let write = !spec.step.read_only();
        let allow = |b: bool| if b { "allow" } else { "deny" };
        let config = json!({
            "$schema": "https://opencode.ai/config.json",
            "autoupdate": false,
            "share": "disabled",
            "permission": {
                "edit": allow(write),
                "bash": allow(write),
                "webfetch": "deny",
            },
            "mcp": {
                "mason": {
                    "type": "local",
                    "command": [self.mcp_bin.display().to_string()],
                    "environment": Value::Object(menv),
                    "enabled": true,
                    "timeout": spec.tool_timeout.as_millis() as u64,
                }
            },
        });
        let mut set = |k: &str, v: String| {
            env.retain(|(ek, _)| ek != k);
            env.push((k.to_string(), v));
        };
        set("OPENCODE_CONFIG_CONTENT", config.to_string());
        set("OPENCODE_DISABLE_AUTOUPDATE", "true".into());
        if !self.state_dir.as_os_str().is_empty() {
            set(
                "XDG_CONFIG_HOME",
                self.state_dir.join("opencode-config").display().to_string(),
            );
        }

        let mut args: Vec<String> = vec!["run".into(), "--format".into(), "json".into()];
        if let Some(m) = &spec.model {
            args.extend(["--model".into(), m.clone()]);
        }
        if let Some(e) = &spec.effort {
            args.extend(["--variant".into(), e.clone()]);
        }
        let stdin = match resume {
            Some((id, note)) => {
                args.extend(["--session".into(), id.into()]);
                match crate::commit_note(&self.signing, spec) {
                    Some(sign) => format!("{note}\n\n{sign}"),
                    None => note.to_string(),
                }
            }
            // No system-prompt flag: the contract's preamble leads the prompt.
            None => format!(
                "{}\n\n{}",
                crate::prompt_lead(&self.signing, spec),
                spec.prompt
            ),
        };
        Ok(AgentCommand {
            program: self.bin.clone(),
            args,
            env,
            cwd: spec.workdir.clone(),
            stdin,
        })
    }
}

/// `1.4.2`, `opencode 1.4.2`, `v1.4.2`: accepted when the major number is supported.
pub fn version_ok(text: &str) -> Result<(), AdapterError> {
    let ver = text
        .split_whitespace()
        .map(|w| w.trim_start_matches('v'))
        .find(|w| w.chars().next().is_some_and(|c| c.is_ascii_digit()));
    let major = ver.and_then(|v| v.split('.').next()?.parse::<u64>().ok());
    match major {
        Some(SUPPORTED_MAJOR) => Ok(()),
        _ => Err(AdapterError::Other(format!(
            "unsupported opencode version {:?}: this adapter knows the flags of opencode {SUPPORTED_MAJOR}.x only. \
             Install a {SUPPORTED_MAJOR}.x release or use another provider",
            clip(text.trim(), 80)
        ))),
    }
}

impl AgentAdapter for OpencodeAdapter {
    fn name(&self) -> &'static str {
        "opencode"
    }

    fn capabilities(&self) -> AgentCaps {
        AgentCaps {
            resume: true,
            mcp: true,
            effort_levels: EFFORT_LEVELS.map(String::from).to_vec(),
            usage_reports: true,
            plan_reports: false,
            text_deltas: false,
            // To be verified against a real install (it is believed to read both).
            reads_instructions: vec!["AGENTS.md".into(), "CLAUDE.md".into()],
            skills: false,
            guard_hook: false,
            read_only_mode: false,
            model_on_resume: false,
            models: vec![],
            ..Default::default()
        }
    }

    /// A free tier gives no window to read, only a refusal with its reset.
    fn usage_model(&self, _billing: BillingKind) -> UsageModel {
        UsageModel::default()
    }

    fn start(&self, spec: SessionSpec) -> Result<Box<dyn SessionHandle>, AdapterError> {
        self.check_version()?;
        let cmd = self.build_command(&spec, None)?;
        let cmd = crate::sandbox::apply(cmd, self.sandbox.as_ref())?;
        launch_process(self.host.as_ref(), cmd, &spec, Dialect::Opencode)
    }

    fn resume(
        &self,
        id: &str,
        note: String,
        spec: SessionSpec,
    ) -> Result<Box<dyn SessionHandle>, AdapterError> {
        self.check_version()?;
        let cmd = self.build_command(&spec, Some((id, &note)))?;
        let cmd = crate::sandbox::apply(cmd, self.sandbox.as_ref())?;
        launch_process(self.host.as_ref(), cmd, &spec, Dialect::Opencode)
    }

    fn reattach(
        &self,
        run_key: &str,
        spec: SessionSpec,
    ) -> Result<Option<Box<dyn SessionHandle>>, AdapterError> {
        let Some(h) = &self.host else {
            return Ok(None);
        };
        Ok(crate::hosted::adoptable_invocation(&h.root, run_key)
            .map(|id| crate::hosted::attach_as(h, id, &spec, Dialect::Opencode)))
    }
}

/// `1m30s`, `2m59.56s`, `45s`, `250ms`, `1h2m` as seconds, rounded up.
fn duration_secs(s: &str) -> Option<u64> {
    let mut total = 0.0f64;
    let mut num = String::new();
    let mut seen = false;
    let mut chars = s.trim().chars().peekable();
    while let Some(c) = chars.next() {
        if c.is_ascii_digit() || c == '.' {
            num.push(c);
            continue;
        }
        let n: f64 = num.parse().ok()?;
        num.clear();
        seen = true;
        match c {
            'h' => total += n * 3600.0,
            'm' if chars.peek() == Some(&'s') => {
                chars.next();
                total += n / 1000.0;
            }
            'm' => total += n * 60.0,
            's' => total += n,
            _ => return None,
        }
    }
    if !num.is_empty() {
        // A bare number is seconds (`Retry-After: 30`).
        total += num.parse::<f64>().ok()?;
        seen = true;
    }
    seen.then(|| total.ceil() as u64)
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// When a refusal says the limit lifts, as an epoch second, from the response headers
/// (`retry-after`, OpenRouter's `x-ratelimit-reset` in epoch milliseconds, Groq's
/// `x-ratelimit-reset-requests` and `-tokens` as durations) or `try again in 7m12s` in the text.
fn reset_epoch(headers: &Value, text: &str, now: u64) -> Option<u64> {
    let h = |k: &str| {
        headers.as_object().and_then(|o| {
            o.iter()
                .find(|(n, _)| n.eq_ignore_ascii_case(k))
                .and_then(|(_, v)| v.as_str().map(String::from).or_else(|| Some(v.to_string())))
        })
    };
    if let Some(s) = h("retry-after-ms").and_then(|v| v.parse::<f64>().ok()) {
        return Some(now + (s / 1000.0).ceil() as u64);
    }
    if let Some(s) = h("retry-after").and_then(|v| duration_secs(&v)) {
        return Some(now + s);
    }
    if let Some(v) = h("x-ratelimit-reset").and_then(|v| v.parse::<u64>().ok()) {
        return Some(if v > 100_000_000_000 {
            v / 1000
        } else if v > 1_000_000_000 {
            v
        } else {
            now + v
        });
    }
    let longest = ["x-ratelimit-reset-requests", "x-ratelimit-reset-tokens"]
        .iter()
        .filter_map(|k| h(k).and_then(|v| duration_secs(&v)))
        .max();
    if let Some(s) = longest {
        return Some(now + s);
    }
    let low = text.to_lowercase();
    let (_, rest) = low.split_once("try again in ")?;
    let d: String = rest
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '.')
        .collect();
    duration_secs(d.trim_end_matches('.')).map(|s| now + s)
}

/// What an `error` event says, in the terms the shared classifier knows: a status code, and a
/// reset time spelled `resets epoch N`.
fn failure(v: &Value, now: u64) -> ResultInfo {
    let e = &v["error"];
    let name = e["name"].as_str().unwrap_or("");
    let data = &e["data"];
    let msg = data["message"]
        .as_str()
        .or_else(|| e["message"].as_str())
        .or_else(|| v["message"].as_str())
        .unwrap_or(if name.is_empty() { "error" } else { name });
    let low = msg.to_lowercase();
    let reported = data["statusCode"]
        .as_u64()
        .or_else(|| data["status"].as_u64())
        .map(|n| n as u32);
    let status = reported.or_else(|| {
        if name == "ProviderAuthError"
            || low.contains("unauthorized")
            || low.contains("api key")
            || low.contains("not logged in")
            || low.contains("authentication")
        {
            Some(401)
        } else if low.contains("rate limit")
            || low.contains("quota")
            || low.contains("too many requests")
            || low.contains("free-models-per-day")
            || low.contains("429")
        {
            Some(429)
        } else if low.contains("overloaded") || low.contains("service unavailable") {
            Some(503)
        } else {
            None
        }
    });
    let text = if status == Some(429) {
        match reset_epoch(&data["responseHeaders"], msg, now) {
            Some(at) => format!("{msg} · resets epoch {at}"),
            None => msg.to_string(),
        }
    } else {
        msg.to_string()
    };
    ResultInfo {
        is_error: true,
        text,
        api_error_status: status,
    }
}

fn limit_snapshot(st: &mut ParseState, r: &ResultInfo) -> Option<AgentEvent> {
    if r.api_error_status != Some(429) {
        return None;
    }
    let until = r
        .text
        .split_once("resets epoch ")
        .and_then(|(_, n)| n.trim().parse::<u64>().ok());
    let snap = UsageSnapshot {
        blocked: Some(Blocked {
            why: BlockedWhy::Unreported(clip(&r.text, 300)),
            until,
        }),
        session_id: st.session_id.clone(),
        ..Default::default()
    };
    if st.usage.as_ref() == Some(&snap) {
        return None;
    }
    st.usage = Some(snap.clone());
    Some(AgentEvent::Usage(snap))
}

/// A tool call's one-line summary and, for an edit, the file event.
fn tool_event(part: &Value, turn: u32) -> Vec<AgentEvent> {
    let tool = part["tool"].as_str().unwrap_or("?");
    let input = &part["state"]["input"];
    let path = input["filePath"]
        .as_str()
        .or_else(|| input["file_path"].as_str())
        .or_else(|| input["path"].as_str());
    let summary = match (tool, path, input["command"].as_str()) {
        ("bash", _, Some(c)) => format!("Running {}", clip(c, 200)),
        (_, Some(p), _) => format!("Using {tool} on {p}"),
        _ => format!("Using {tool}"),
    };
    // opencode names an MCP tool `<server>_<tool>`.
    let name = match tool.strip_prefix("mason_") {
        Some(t) => format!("mcp__mason__{t}"),
        None => tool.to_string(),
    };
    let mut out = vec![AgentEvent::ToolCall { name, summary }];
    if let (Some(p), "edit" | "write") = (path, tool) {
        let mut truncated = false;
        let mut cap = |s: &str| {
            let max = mason_adapter_api::FILE_EDIT_TEXT_MAX;
            if s.len() > max {
                truncated = true;
                let mut n = max;
                while !s.is_char_boundary(n) {
                    n -= 1;
                }
                s[..n].to_string()
            } else {
                s.to_string()
            }
        };
        let (old, new) = if tool == "edit" {
            (
                Some(cap(input["oldString"].as_str().unwrap_or(""))),
                cap(input["newString"].as_str().unwrap_or("")),
            )
        } else {
            (None, cap(input["content"].as_str().unwrap_or("")))
        };
        out.push(AgentEvent::FileEdit {
            tool: tool.to_string(),
            path: p.to_string(),
            old,
            new,
            truncated,
            turn,
        });
    }
    out
}

/// Parse one `opencode run --format json` line. Unknown or malformed lines yield nothing.
pub fn parse_line(line: &str, st: &mut ParseState) -> Vec<AgentEvent> {
    parse_line_at(line, st, now_secs())
}

/// [`parse_line`] with the clock given, for tests.
pub fn parse_line_at(line: &str, st: &mut ParseState, now: u64) -> Vec<AgentEvent> {
    let Ok(v) = serde_json::from_str::<Value>(line) else {
        return vec![];
    };
    let mut out = vec![];
    if st.session_id.is_none() {
        st.session_id = v["sessionID"].as_str().map(String::from);
    }
    let part = &v["part"];
    match v["type"].as_str() {
        Some("text") => {
            // Only a finished part: a streamed one carries no `time.end`.
            if let Some(t) = part["text"].as_str().filter(|t| !t.is_empty()) {
                out.push(AgentEvent::Text(t.to_string()));
            }
        }
        Some("tool_use") => {
            out.extend(tool_event(part, st.turns + 1));
        }
        Some("step_finish") => {
            let t = &part["tokens"];
            // opencode reports a cost in dollars (zero on a free model); a figure is kept as
            // given, and its absence stays unreported.
            let report = TokenReport {
                input: num(t, "input"),
                output: num(t, "output"),
                cache_read: num(&t["cache"], "read"),
                cache_create: num(&t["cache"], "write"),
                cost_usd: part["cost"].as_f64(),
            };
            st.add_turn(&report);
            st.turns += 1;
            out.push(AgentEvent::Tokens(report));
            if !st.result.as_ref().is_some_and(|r| r.is_error) {
                st.result = Some(ResultInfo {
                    is_error: false,
                    text: String::new(),
                    api_error_status: None,
                });
            }
        }
        Some("error") => {
            let r = failure(&v, now);
            out.extend(limit_snapshot(st, &r));
            st.result = Some(r);
        }
        _ => {}
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::claude::final_outcome;
    use mason_adapter_api::{Outcome, StepKind};

    const NOW: u64 = 1_800_000_000;

    fn parse(name: &str) -> (Vec<AgentEvent>, ParseState) {
        let text = std::fs::read_to_string(format!(
            "{}/fixtures/opencode/{name}",
            env!("CARGO_MANIFEST_DIR")
        ))
        .unwrap();
        let mut st = ParseState::new(Dialect::Opencode);
        let ev = text
            .lines()
            .flat_map(|l| parse_line_at(l, &mut st, NOW))
            .collect();
        (ev, st)
    }

    #[test]
    fn a_plain_run_has_text_tokens_and_a_cost() {
        let (ev, st) = parse("plain.jsonl");
        assert_eq!(st.session_id.as_deref(), Some("ses_plain1"));
        assert!(ev
            .iter()
            .any(|e| matches!(e, AgentEvent::Text(t) if t == "pong")));
        let t = ev
            .iter()
            .find_map(|e| match e {
                AgentEvent::Tokens(t) => Some(t),
                _ => None,
            })
            .unwrap();
        assert_eq!(
            (t.input, t.output, t.cache_read, t.cache_create),
            (Some(120), Some(4), Some(100), Some(7))
        );
        assert_eq!(t.cost_usd, Some(0.0));
        assert_eq!(final_outcome(&st, false, Some(0), ""), Outcome::NoResult);
        assert_eq!(final_outcome(&st, true, Some(0), ""), Outcome::Accepted);
    }

    #[test]
    fn a_tool_run_reports_commands_edits_and_the_contract_call() {
        let (ev, st) = parse("tool_run.jsonl");
        let names: Vec<&str> = ev
            .iter()
            .filter_map(|e| match e {
                AgentEvent::ToolCall { name, .. } => Some(name.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(names, ["bash", "edit", "mcp__mason__submit_plan"]);
        assert!(ev.iter().any(|e| matches!(e,
            AgentEvent::FileEdit { path, new, .. } if path == "/work/a.txt" && new == "b")));
        assert_eq!(final_outcome(&st, true, Some(0), ""), Outcome::Accepted);
    }

    #[test]
    fn a_429_is_a_hold_with_the_reset_from_its_headers() {
        let (ev, st) = parse("limit_openrouter.jsonl");
        assert_eq!(
            final_outcome(&st, false, Some(1), ""),
            Outcome::UsageLimit {
                resets_at: Some("epoch 1800003600".into())
            }
        );
        assert!(ev.iter().any(|e| matches!(e, AgentEvent::Usage(u)
            if u.blocked.as_ref().and_then(|b| b.until) == Some(1_800_003_600))));
    }

    #[test]
    fn a_groq_limit_reads_its_retry_after_and_its_text() {
        let (_, st) = parse("limit_groq.jsonl");
        assert_eq!(
            final_outcome(&st, false, Some(1), ""),
            Outcome::UsageLimit {
                resets_at: Some(format!("epoch {}", NOW + 432))
            }
        );
        // The text alone, with no headers.
        let r = failure(
            &json!({"error": {"name": "APIError", "data": {"message":
                "Rate limit reached for model x. Please try again in 7m12s."}}}),
            NOW,
        );
        assert_eq!(r.api_error_status, Some(429));
        assert!(r.text.ends_with(&format!("resets epoch {}", NOW + 432)));
    }

    #[test]
    fn an_auth_error_is_not_logged_in() {
        let (_, st) = parse("auth_error.jsonl");
        assert!(matches!(
            final_outcome(&st, false, Some(1), ""),
            Outcome::NotLoggedIn { .. }
        ));
    }

    #[test]
    fn a_provider_outage_is_a_hold_not_a_failure() {
        let (_, st) = parse("provider_down.jsonl");
        assert!(matches!(
            final_outcome(&st, false, Some(1), ""),
            Outcome::ProviderDown { .. }
        ));
    }

    #[test]
    fn no_result_at_all_is_a_crash_and_junk_is_ignored() {
        let mut st = ParseState::new(Dialect::Opencode);
        assert!(parse_line_at("not json", &mut st, NOW).is_empty());
        assert!(parse_line_at("{\"type\":\"step_start\"}", &mut st, NOW).is_empty());
        assert!(matches!(
            final_outcome(&st, false, Some(139), "segfault"),
            Outcome::Crash { .. }
        ));
    }

    #[test]
    fn durations_and_reset_headers() {
        assert_eq!(duration_secs("2m59.56s"), Some(180));
        assert_eq!(duration_secs("1h2m"), Some(3720));
        assert_eq!(duration_secs("250ms"), Some(1));
        assert_eq!(duration_secs("30"), Some(30));
        assert_eq!(duration_secs("soon"), None);
        let h = json!({"Retry-After": "30"});
        assert_eq!(reset_epoch(&h, "", NOW), Some(NOW + 30));
        let h = json!({"x-ratelimit-reset": "1800003600000"});
        assert_eq!(reset_epoch(&h, "", NOW), Some(1_800_003_600));
        assert_eq!(reset_epoch(&json!({}), "no hint", NOW), None);
    }

    #[test]
    fn only_version_one_is_accepted() {
        assert!(version_ok("1.4.2\n").is_ok());
        assert!(version_ok("opencode v1.0.0").is_ok());
        for bad in ["2.0.1", "0.9.0", "", "dev"] {
            let e = version_ok(bad).unwrap_err().to_string();
            assert!(e.contains("unsupported opencode version"), "{e}");
        }
    }

    fn spec(step: StepKind) -> SessionSpec {
        let mut s = SessionSpec::new(step, "do it", "/work");
        s.model = Some("openrouter/qwen/qwen3-coder:free".into());
        s.effort = Some("high".into());
        s
    }

    fn adapter() -> OpencodeAdapter {
        let mut a = OpencodeAdapter::new("opencode", "/bin/mason-mcp", "/state");
        a.parent_env = Some(vec![
            ("PATH".into(), "/usr/bin".into()),
            ("GROQ_API_KEY".into(), "k".into()),
            ("ANTHROPIC_API_KEY".into(), "no".into()),
            ("GITHUB_TOKEN".into(), "no".into()),
        ]);
        a
    }

    fn config_of(c: &AgentCommand) -> Value {
        let (_, v) = c
            .env
            .iter()
            .find(|(k, _)| k == "OPENCODE_CONFIG_CONTENT")
            .unwrap();
        serde_json::from_str(v).unwrap()
    }

    #[test]
    fn argv_per_step_kind_and_permissions() {
        let c = adapter()
            .build_command(&spec(StepKind::Explore), None)
            .unwrap();
        assert_eq!(
            c.args.join(" "),
            "run --format json --model openrouter/qwen/qwen3-coder:free --variant high"
        );
        assert!(c.stdin.ends_with("do it"));
        let cfg = config_of(&c);
        assert_eq!(cfg["permission"]["edit"], "deny");
        assert_eq!(cfg["permission"]["bash"], "deny");
        assert_eq!(cfg["mcp"]["mason"]["command"][0], "/bin/mason-mcp");
        assert_eq!(
            cfg["mcp"]["mason"]["environment"]["MASON_STEP_KIND"],
            "explore"
        );
        assert_eq!(cfg["mcp"].as_object().unwrap().len(), 1, "one MCP server");
        let d = adapter()
            .build_command(&spec(StepKind::Develop), None)
            .unwrap();
        assert_eq!(config_of(&d)["permission"]["edit"], "allow");
        assert_eq!(config_of(&d)["permission"]["webfetch"], "deny");
        let has = |k: &str, v: &str| d.env.iter().any(|(e, x)| e == k && x == v);
        let want = std::path::Path::new("/state")
            .join("opencode-config")
            .display()
            .to_string();
        assert!(has("XDG_CONFIG_HOME", &want));
        assert!(has("OPENCODE_DISABLE_AUTOUPDATE", "true"));
    }

    #[test]
    fn resume_continues_the_session_with_the_note_alone() {
        let c = adapter()
            .build_command(&spec(StepKind::Develop), Some(("ses_9", "carry on")))
            .unwrap();
        assert!(
            c.args.join(" ").ends_with("--session ses_9"),
            "{:?}",
            c.args
        );
        assert_eq!(c.stdin, "carry on");
    }

    #[test]
    fn a_writing_session_carries_the_accounts_line_on_a_start_and_a_resume() {
        let mut a = adapter();
        let credit = mason_adapter_api::credit::Credit::parse("Qwen4 <noreply@qwen.ai>").unwrap();
        let line = "`Co-Authored-By: Qwen4 <noreply@qwen.ai>`";
        a.signing = mason_adapter_api::credit::Signing::As(credit);
        let c = a.build_command(&spec(StepKind::Develop), None).unwrap();
        assert!(
            c.stdin.contains(line) && c.stdin.ends_with("do it"),
            "{}",
            c.stdin
        );
        let c = a
            .build_command(&spec(StepKind::Develop), Some(("ses_9", "carry on")))
            .unwrap();
        assert!(
            c.stdin.starts_with("carry on") && c.stdin.contains(line),
            "{}",
            c.stdin
        );
        let c = a.build_command(&spec(StepKind::Explore), None).unwrap();
        assert!(!c.stdin.contains("Co-Authored-By"), "{}", c.stdin);
    }

    #[test]
    fn only_the_backends_variables_get_through() {
        let c = adapter()
            .build_command(&spec(StepKind::Explore), None)
            .unwrap();
        let has = |k: &str| c.env.iter().any(|(e, _)| e == k);
        assert!(has("PATH") && has("GROQ_API_KEY"));
        assert!(!has("ANTHROPIC_API_KEY") && !has("GITHUB_TOKEN"));
    }
}
