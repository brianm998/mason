// SPDX-License-Identifier: GPL-3.0-or-later

//! The Google Antigravity CLI (`agy`) adapter, for a personal Google account on
//! its free plan (a weekly quota). It runs `agy` headless with streaming JSON,
//! gives it the step contract through an MCP config file naming the MASON server
//! only, and turns its JSON lines into [`AgentEvent`]s.
//!
//! NOTHING HERE WAS CHECKED AGAINST THE REAL CLI. No `agy` binary and no Google
//! login were available where this was written, so every flag, every event name
//! and the `agy usage` output below are assumptions: the stream follows the shape
//! Gemini CLI's `--output-format stream-json` had (`init`, `message`, `tool_use`,
//! `error`, `result`), the CLI that `agy` replaced, and the flags follow it too.
//! The fixtures in `fixtures/antigravity/` are synthetic. docs/stages/s1639.md
//! lists what the owner has to confirm with `mason provider test`.
//!
//! The CLI has no resume that was seen working, so `caps.resume` is false and
//! [`AntigravityAdapter::resume`] starts a fresh session whose prompt carries the
//! note after the original prompt (the runner's restart path).

use crate::claude::{
    clip, launch_process, num, sanitized_env_for, AgentCommand, Dialect, ParseState, ResultInfo,
};
use mason_adapter_api::{
    netguard, AdapterError, AgentAdapter, AgentCaps, AgentEvent, BillingKind, Blocked, BlockedWhy,
    SessionHandle, SessionSpec, TokenReport, UsageModel, UsageSnapshot, Window, WindowSpec,
    WindowState,
};
use serde_json::{json, Value};
use std::path::PathBuf;

const PREFIXES: &[&str] = &["LC_", "AGY_", "ANTIGRAVITY_", "GEMINI_", "GOOGLE_GEMINI_"];

/// The CLI has no effort setting that was seen.
pub const EFFORT_LEVELS: [&str; 0] = [];

/// The free plan's one window: a week (its size is not published).
pub const WEEKLY: &str = "weekly";
const WEEK_SECS: u64 = 7 * 24 * 3600;

#[derive(Clone, Debug)]
pub struct AntigravityAdapter {
    /// The `agy` executable (or a scripted stand-in).
    pub bin: PathBuf,
    /// The MCP bridge executable that exposes the step contract.
    pub mcp_bin: PathBuf,
    pub state_dir: PathBuf,
    pub parent_env: Option<Vec<(String, String)>>,
    pub host: Option<crate::hosted::HostLaunch>,
    pub sandbox: Option<crate::sandbox::SandboxPolicy>,
    /// The allowlist proxy the sandbox points at, kept running as long as the adapter is.
    pub egress: Option<std::sync::Arc<crate::egress::Proxy>>,
    /// How a session that may write signs its commits (task 4741).
    pub signing: mason_adapter_api::credit::Signing,
}

impl AntigravityAdapter {
    pub fn new(
        bin: impl Into<PathBuf>,
        mcp_bin: impl Into<PathBuf>,
        state_dir: impl Into<PathBuf>,
    ) -> Self {
        AntigravityAdapter {
            bin: bin.into(),
            mcp_bin: mcp_bin.into(),
            state_dir: state_dir.into(),
            parent_env: None,
            host: None,
            sandbox: None,
            egress: None,
            signing: Default::default(),
        }
    }

    pub fn with_host(mut self, h: crate::hosted::HostLaunch) -> Self {
        self.host = Some(h);
        self
    }

    /// Where the MCP config for this session goes, and what is in it: the MASON
    /// server and no other.
    pub fn mcp_config(&self, spec: &SessionSpec) -> (PathBuf, String) {
        let h = spec
            .workdir
            .display()
            .to_string()
            .bytes()
            .fold(0u64, |a, b| a.wrapping_mul(31).wrapping_add(u64::from(b)));
        let path = self
            .state_dir
            .join("agy-mcp")
            .join(format!("{}-{h:x}.json", spec.step.name()));
        let mut env = serde_json::Map::new();
        env.insert("MASON_STEP_KIND".into(), json!(spec.step.name()));
        if let Some(t) = &spec.tools {
            env.insert("MASON_TOOLS".into(), json!(t.join(",")));
        }
        if let Some(s) = spec.contract.as_ref().and_then(|c| c.sock()) {
            env.insert("MASON_CONTRACT_SOCK".into(), json!(s.display().to_string()));
            if let Some(t) = spec.contract.as_ref().and_then(|c| c.token()) {
                env.insert("MASON_CONTRACT_TOKEN".into(), json!(t));
            }
        }
        let text = json!({"mcpServers": {"mason": {
            "command": self.mcp_bin.display().to_string(),
            "args": [],
            "env": env,
            "timeout": spec.tool_timeout.as_millis() as u64,
            "trust": true,
        }}});
        (path, text.to_string())
    }

    pub fn build_command(&self, spec: &SessionSpec) -> Result<AgentCommand, AdapterError> {
        let parent = self
            .parent_env
            .clone()
            .unwrap_or_else(|| std::env::vars().collect());
        let sock = spec.contract.as_ref().and_then(|c| c.sock());
        let env = sanitized_env_for(spec, parent, sock.as_deref(), PREFIXES);
        let base_url = env
            .iter()
            .find(|(k, _)| k == "GOOGLE_GEMINI_BASE_URL")
            .map(|(_, v)| v.as_str());
        netguard::check_endpoint("GOOGLE_GEMINI_BASE_URL", base_url)?;

        let (cfg, _) = self.mcp_config(spec);
        let mut args: Vec<String> = vec![
            "--output-format".into(),
            "stream-json".into(),
            // Read-only steps get the CLI's plan mode (no edits, no commands that
            // change anything). The others run unattended: MASON's sandbox and the
            // allowlist are what bound them, as with the other adapters.
            "--approval-mode".into(),
            if spec.step.read_only() {
                "plan"
            } else {
                "yolo"
            }
            .into(),
            "--mcp-config".into(),
            cfg.display().to_string(),
            "--allowed-mcp-server-names".into(),
            "mason".into(),
        ];
        // The account's model; with none given the CLI picks the plan's.
        if let Some(m) = &spec.model {
            args.extend(["--model".into(), m.clone()]);
        }
        // The prompt arrives on stdin.
        args.extend(["--prompt".into(), "-".into()]);
        Ok(AgentCommand {
            program: self.bin.clone(),
            args,
            env,
            cwd: spec.workdir.clone(),
            stdin: format!(
                "{}\n\n{}",
                crate::prompt_lead(&self.signing, spec),
                spec.prompt
            ),
        })
    }

    fn launch(&self, spec: SessionSpec) -> Result<Box<dyn SessionHandle>, AdapterError> {
        let cmd = self.build_command(&spec)?;
        let (path, text) = self.mcp_config(&spec);
        if let Some(d) = path.parent() {
            std::fs::create_dir_all(d).map_err(AdapterError::Spawn)?;
        }
        // The config holds the session's contract token: the owner alone reads it.
        let mut o = std::fs::OpenOptions::new();
        o.write(true).create(true).truncate(true);
        mason_platform::fs::owner_only(&mut o);
        {
            use std::io::Write;
            let mut f = o.open(&path).map_err(AdapterError::Spawn)?;
            f.write_all(text.as_bytes()).map_err(AdapterError::Spawn)?;
        }
        let cmd = crate::sandbox::apply(cmd, self.sandbox.as_ref())?;
        launch_process(self.host.as_ref(), cmd, &spec, Dialect::Antigravity)
    }
}

impl AgentAdapter for AntigravityAdapter {
    fn name(&self) -> &'static str {
        "agy"
    }

    fn capabilities(&self) -> AgentCaps {
        AgentCaps {
            resume: false,
            mcp: true,
            effort_levels: vec![],
            usage_reports: true,
            plan_reports: false,
            text_deltas: false,
            // Which instruction files the CLI reads by itself was not seen, so the
            // prompt carries the project's (decision 1617).
            reads_instructions: vec![],
            skills: false,
            guard_hook: false,
            read_only_mode: false,
            model_on_resume: false,
            models: vec![],
            ..Default::default()
        }
    }

    /// One weekly window with a utilization where `agy usage` gives one.
    fn usage_model(&self, _billing: BillingKind) -> UsageModel {
        UsageModel {
            windows: vec![WindowSpec::new(WEEKLY, "Week", Some(WEEK_SECS))],
            utilization: true,
            overage: false,
            spend: false,
        }
    }

    /// `agy usage --output-format json`, which shows the remaining quota without
    /// starting a session. Its output was never seen (see the module note), so the
    /// reading is taken only from the fields [`parse_usage`] knows and an output it
    /// does not understand is `None`, not a guess.
    fn probe_usage(&self, _billing: BillingKind) -> Result<Option<UsageSnapshot>, AdapterError> {
        let parent = self
            .parent_env
            .clone()
            .unwrap_or_else(|| std::env::vars().collect());
        let spec = SessionSpec::new(
            mason_adapter_api::StepKind::Explore,
            "",
            std::env::temp_dir(),
        );
        let env = sanitized_env_for(&spec, parent, None, PREFIXES);
        netguard::check_endpoint(
            "GOOGLE_GEMINI_BASE_URL",
            env.iter()
                .find(|(k, _)| k == "GOOGLE_GEMINI_BASE_URL")
                .map(|(_, v)| v.as_str()),
        )?;
        let out = std::process::Command::new(&self.bin)
            .args(["usage", "--output-format", "json"])
            .env_clear()
            .envs(env)
            .stdin(std::process::Stdio::null())
            .output();
        let Ok(out) = out else {
            // No CLI installed: nothing to read.
            return Ok(None);
        };
        if !out.status.success() {
            return Ok(None);
        }
        Ok(parse_usage(&String::from_utf8_lossy(&out.stdout)))
    }

    fn start(&self, spec: SessionSpec) -> Result<Box<dyn SessionHandle>, AdapterError> {
        self.launch(spec)
    }

    /// No resume was seen working: a fresh session whose prompt ends with the note.
    fn resume(
        &self,
        _id: &str,
        note: String,
        mut spec: SessionSpec,
    ) -> Result<Box<dyn SessionHandle>, AdapterError> {
        spec.prompt = format!(
            "{}\n\nThis step was interrupted and is being started again. Note from MASON:\n{note}",
            spec.prompt
        );
        self.launch(spec)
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
            .map(|id| crate::hosted::attach_as(h, id, &spec, Dialect::Antigravity)))
    }
}

/// The weekly window out of `agy usage --output-format json`. Accepted, from the
/// object or from its `weekly` / `quota` member: `remaining_fraction` or
/// `used_fraction` (0..=1, or a percentage above 1), `remaining`+`limit`, and
/// `resets_at` (epoch seconds) or `resets_in_seconds`. `now` is for the relative
/// form. Anything else leaves the field empty.
pub fn parse_usage(text: &str) -> Option<UsageSnapshot> {
    parse_usage_at(text, std::time::SystemTime::now())
}

pub fn parse_usage_at(text: &str, now: std::time::SystemTime) -> Option<UsageSnapshot> {
    let v: Value = serde_json::from_str(text.trim()).ok()?;
    let w = ["weekly", "quota"]
        .iter()
        .map(|k| &v[*k])
        .find(|m| m.is_object())
        .unwrap_or(&v);
    let frac = |x: f64| if x > 1.0 { x / 100.0 } else { x };
    let used = w["used_fraction"]
        .as_f64()
        .or_else(|| w["remaining_fraction"].as_f64().map(|r| 1.0 - frac(r)))
        .or_else(|| {
            let (r, l) = (w["remaining"].as_f64()?, w["limit"].as_f64()?);
            (l > 0.0).then(|| 1.0 - r / l)
        })
        .map(|u| frac(u).clamp(0.0, 1.0));
    let epoch = |t: SystemTime| {
        t.duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs())
    };
    let resets_at = num(w, "resets_at")
        .or_else(|| num(w, "resets_in_seconds").map(|s| epoch(now).saturating_add(s)));
    if used.is_none() && resets_at.is_none() {
        return None;
    }
    let state = match used {
        Some(u) if u >= 1.0 => WindowState::Blocked,
        _ => WindowState::Ok,
    };
    Some(UsageSnapshot {
        windows: vec![Window {
            id: WEEKLY.into(),
            label: "Week".into(),
            length_secs: Some(WEEK_SECS),
            utilization: used,
            resets_at,
            state,
        }],
        blocked: (state == WindowState::Blocked).then(|| Blocked {
            why: BlockedWhy::Window(WEEKLY.into()),
            until: resets_at,
        }),
        ..Default::default()
    })
}

use std::time::SystemTime;

/// What a failure message says about the provider, in the terms the shared
/// classifier knows: a status code, and a reset time spelled `resets <when>`.
fn failure(msg: &str) -> ResultInfo {
    let low = msg.to_lowercase();
    let status = if low.contains("quota")
        || low.contains("resource_exhausted")
        || low.contains("rate limit")
        || low.contains("429")
    {
        Some(429)
    } else if low.contains("sign in")
        || low.contains("log in")
        || low.contains("not authenticated")
        || low.contains("unauthenticated")
    {
        Some(401)
    } else if low.contains("unavailable")
        || low.contains("overloaded")
        || low.contains("internal error")
        || low.contains("503")
        || low.contains("500")
    {
        Some(503)
    } else {
        None
    };
    let text = ["reset after ", "resets in ", "resets at ", "resets "]
        .iter()
        .find_map(|k| low.find(k).map(|i| (k, i)))
        .map_or_else(
            || msg.to_string(),
            |(k, i)| {
                let when = msg[i + k.len()..].trim().trim_end_matches('.');
                format!("{msg} · resets {when}")
            },
        );
    ResultInfo {
        is_error: true,
        text,
        api_error_status: status,
    }
}

/// A refusal is the only usage signal in the stream: no figures, only that work was
/// refused and the text it came with. A refusal that names the quota is the free
/// plan's one window (the week) being used up, with no utilization or reset time
/// beyond what the text says; any other refusal is reported as it was said.
fn limit_snapshot(st: &mut ParseState, msg: &str) -> Option<AgentEvent> {
    if failure(msg).api_error_status != Some(429) {
        return None;
    }
    let quota = msg.to_lowercase().contains("quota");
    let snap = UsageSnapshot {
        windows: if quota {
            vec![Window {
                id: WEEKLY.into(),
                label: "Week".into(),
                length_secs: Some(WEEK_SECS),
                utilization: None,
                resets_at: None,
                state: WindowState::Blocked,
            }]
        } else {
            vec![]
        },
        blocked: Some(Blocked {
            why: if quota {
                BlockedWhy::Window(WEEKLY.into())
            } else {
                BlockedWhy::Unreported(clip(msg, 300))
            },
            until: None,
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

/// Parse one stream line. Unknown or malformed lines yield nothing.
pub fn parse_line(line: &str, st: &mut ParseState) -> Vec<AgentEvent> {
    let Ok(v) = serde_json::from_str::<Value>(line) else {
        return vec![];
    };
    let mut out = vec![];
    match v["type"].as_str() {
        Some("init") => {
            st.session_id = v["session_id"].as_str().map(String::from);
            if let Some(m) = v["model"].as_str().filter(|m| !m.is_empty()) {
                out.push(AgentEvent::Model(m.to_string()));
            }
        }
        Some("message") if v["role"].as_str() == Some("assistant") => {
            if let Some(t) = v["content"].as_str().filter(|t| !t.is_empty()) {
                out.push(AgentEvent::Text(t.to_string()));
            }
        }
        Some("tool_use") => {
            let name = v["tool_name"].as_str().unwrap_or("?");
            out.push(AgentEvent::ToolCall {
                name: name.to_string(),
                summary: clip(&format!("Using {name}"), 200),
            });
        }
        Some("error") if v["severity"].as_str() != Some("warning") && st.result.is_none() => {
            let m = v["message"].as_str().unwrap_or("error");
            st.result = Some(failure(m));
            out.extend(limit_snapshot(st, m));
        }
        Some("result") => {
            if v["status"].as_str() == Some("success") {
                let s = &v["stats"];
                let report = TokenReport {
                    // `input_tokens` includes the cached part.
                    input: crate::claude::input_without_cache(
                        num(s, "input_tokens"),
                        num(s, "cached"),
                    ),
                    output: num(s, "output_tokens"),
                    cache_read: num(s, "cached"),
                    cache_create: None,
                    cost_usd: None,
                };
                st.add_turn(&report);
                out.push(AgentEvent::Tokens(report));
                st.result = Some(ResultInfo {
                    is_error: false,
                    text: String::new(),
                    api_error_status: None,
                });
            } else {
                let m = v["error"]["message"]
                    .as_str()
                    .or_else(|| v["message"].as_str())
                    .unwrap_or("the run failed");
                st.result = Some(failure(m));
                out.extend(limit_snapshot(st, m));
            }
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
    use std::time::{Duration, UNIX_EPOCH};

    fn parse(name: &str) -> (Vec<AgentEvent>, ParseState) {
        let text = std::fs::read_to_string(format!(
            "{}/fixtures/antigravity/{name}",
            env!("CARGO_MANIFEST_DIR")
        ))
        .unwrap();
        let mut st = ParseState::new(Dialect::Antigravity);
        let ev = text
            .lines()
            .flat_map(|l| crate::claude::parse_line(l, &mut st))
            .collect();
        (ev, st)
    }

    #[test]
    fn a_plain_run_has_text_a_model_tokens_and_no_cost() {
        let (ev, st) = parse("plain.jsonl");
        assert_eq!(st.session_id.as_deref(), Some("agy-session-1"));
        assert!(ev
            .iter()
            .any(|e| matches!(e, AgentEvent::Model(m) if m == "gemini-3-pro")));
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
            (t.input, t.output, t.cache_read),
            (Some(20), Some(4), Some(100))
        );
        assert_eq!(t.cost_usd, None);
        assert_eq!(final_outcome(&st, false, Some(0), ""), Outcome::NoResult);
        assert_eq!(final_outcome(&st, true, Some(0), ""), Outcome::Accepted);
    }

    #[test]
    fn a_quota_refusal_is_a_hold_with_the_reset_and_blocks_the_week_with_no_invented_figure() {
        let (ev, st) = parse("quota_exhausted.jsonl");
        assert_eq!(
            final_outcome(&st, false, Some(1), ""),
            Outcome::UsageLimit {
                resets_at: Some("3h12m5s".into())
            }
        );
        let snaps: Vec<_> = ev
            .iter()
            .filter_map(|e| match e {
                AgentEvent::Usage(u) => Some(u),
                _ => None,
            })
            .collect();
        assert_eq!(snaps.len(), 1, "the repeated message is one snapshot");
        let w = snaps[0].window(WEEKLY).unwrap();
        assert_eq!(
            (w.state, w.utilization, w.resets_at),
            (WindowState::Blocked, None, None)
        );
        assert_eq!(
            snaps[0].blocked.as_ref().unwrap().why,
            BlockedWhy::Window(WEEKLY.into())
        );
    }

    #[test]
    fn a_sign_in_error_is_not_logged_in() {
        let (_, st) = parse("not_logged_in.jsonl");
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
    fn a_warning_does_not_end_the_run_and_tool_calls_are_reported() {
        let (ev, st) = parse("tool_run.jsonl");
        let names: Vec<&str> = ev
            .iter()
            .filter_map(|e| match e {
                AgentEvent::ToolCall { name, .. } => Some(name.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(names, ["run_shell_command", "mcp_mason_submit_plan"]);
        assert_eq!(final_outcome(&st, true, Some(0), ""), Outcome::Accepted);
    }

    #[test]
    fn no_result_at_all_is_a_crash_and_junk_is_ignored() {
        let mut st = ParseState::new(Dialect::Antigravity);
        assert!(crate::claude::parse_line("not json", &mut st).is_empty());
        assert!(crate::claude::parse_line("{\"type\":\"other\"}", &mut st).is_empty());
        assert!(matches!(
            final_outcome(&st, false, Some(139), "segfault"),
            Outcome::Crash { .. }
        ));
    }

    fn usage_fixture(name: &str) -> String {
        std::fs::read_to_string(format!(
            "{}/fixtures/antigravity/{name}",
            env!("CARGO_MANIFEST_DIR")
        ))
        .unwrap()
    }

    #[test]
    fn the_usage_output_fills_the_weekly_window() {
        let u = parse_usage_at(&usage_fixture("usage.json"), UNIX_EPOCH).unwrap();
        let w = u.window(WEEKLY).unwrap();
        assert_eq!(w.utilization, Some(0.25));
        assert_eq!(w.resets_at, Some(1_800_000_000));
        assert_eq!(w.length_secs, Some(WEEK_SECS));
        assert_eq!((w.state, u.blocked.is_none()), (WindowState::Ok, true));
    }

    #[test]
    fn a_used_up_week_is_blocked_until_the_reset_and_a_relative_reset_uses_now() {
        let now = UNIX_EPOCH + Duration::from_secs(1000);
        let u = parse_usage_at(r#"{"remaining_fraction":0,"resets_in_seconds":60}"#, now).unwrap();
        let b = u.blocked.unwrap();
        assert_eq!(
            (b.why, b.until),
            (BlockedWhy::Window(WEEKLY.into()), Some(1060))
        );
    }

    #[test]
    fn an_output_it_does_not_understand_is_nothing_not_a_guess() {
        assert!(parse_usage_at("not json", UNIX_EPOCH).is_none());
        assert!(parse_usage_at(r#"{"plan":"free"}"#, UNIX_EPOCH).is_none());
    }

    fn spec(step: StepKind) -> SessionSpec {
        let mut s = SessionSpec::new(step, "do it", "/work");
        s.model = Some("gemini-3-pro".into());
        s
    }

    fn adapter() -> AntigravityAdapter {
        let mut a = AntigravityAdapter::new("agy", "/bin/mason-mcp", "/state");
        a.parent_env = Some(vec![
            ("PATH".into(), "/usr/bin".into()),
            ("GEMINI_API_KEY".into(), "k".into()),
            ("OPENAI_API_KEY".into(), "no".into()),
            ("GITHUB_TOKEN".into(), "no".into()),
        ]);
        a
    }

    #[test]
    fn a_writing_session_carries_the_accounts_line_and_a_resume_too() {
        let mut a = adapter();
        let credit = mason_adapter_api::credit::Credit::parse("Qwen4 <noreply@qwen.ai>").unwrap();
        let line = "`Co-Authored-By: Qwen4 <noreply@qwen.ai>`";
        a.signing = mason_adapter_api::credit::Signing::As(credit);
        let stdin = |sp: &SessionSpec| a.build_command(sp).unwrap().stdin;
        assert!(stdin(&spec(StepKind::Develop)).contains(line));
        // A resume is a fresh start whose prompt ends with the note.
        let mut again = spec(StepKind::Develop);
        again.prompt = "do it\n\nNote from MASON:\ncarry on".into();
        assert!(stdin(&again).contains(line));
        assert!(!stdin(&spec(StepKind::Explore)).contains("Co-Authored-By"));
    }

    #[test]
    fn the_command_is_read_only_for_explore_and_names_only_the_mason_server() {
        let c = adapter().build_command(&spec(StepKind::Explore)).unwrap();
        let a = c.args.join(" ");
        assert!(a.contains("--approval-mode plan"), "{a}");
        assert!(a.contains("--allowed-mcp-server-names mason"));
        assert!(a.contains("--model gemini-3-pro"));
        assert!(a.ends_with("--prompt -"));
        assert!(c.stdin.ends_with("do it"));
        let d = adapter().build_command(&spec(StepKind::Develop)).unwrap();
        assert!(d.args.join(" ").contains("--approval-mode yolo"));
        let (path, text) = adapter().mcp_config(&spec(StepKind::Explore));
        assert!(path.starts_with("/state/agy-mcp"));
        let v: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(v["mcpServers"].as_object().unwrap().len(), 1);
        assert_eq!(v["mcpServers"]["mason"]["command"], "/bin/mason-mcp");
        assert_eq!(
            v["mcpServers"]["mason"]["env"]["MASON_STEP_KIND"],
            "explore"
        );
    }

    #[test]
    fn no_model_means_the_accounts_own() {
        let mut s = spec(StepKind::Explore);
        s.model = None;
        let c = adapter().build_command(&s).unwrap();
        assert!(!c.args.iter().any(|a| a == "--model"));
    }

    #[test]
    fn only_the_providers_variables_get_through() {
        let c = adapter().build_command(&spec(StepKind::Explore)).unwrap();
        let has = |k: &str| c.env.iter().any(|(e, _)| e == k);
        assert!(has("PATH") && has("GEMINI_API_KEY"));
        assert!(!has("OPENAI_API_KEY") && !has("GITHUB_TOKEN"));
    }

    #[test]
    fn capabilities_say_no_resume_and_no_effort() {
        let c = adapter().capabilities();
        assert!(!c.resume && c.mcp && c.effort_levels.is_empty());
        assert_eq!(
            adapter().usage_model(BillingKind::Subscription).windows[0].id,
            WEEKLY
        );
    }
}
