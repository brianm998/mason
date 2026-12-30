// SPDX-License-Identifier: GPL-3.0-or-later

//! The GitHub Copilot CLI (`copilot`) adapter, for an account on the Copilot Free
//! plan (a monthly credit allowance). It runs `copilot -p` non-interactively with
//! `--output-format json` (JSON lines), gives it the step contract through an MCP
//! config file naming the MASON server only, and turns the lines into
//! [`AgentEvent`]s.
//!
//! A session must have no GitHub access of its own: MASON is the only bridge to
//! GitHub. The CLI ships with GitHub's own MCP server, so every command line here
//! switches the built-in servers off, names that one in a `--disable-mcp-server`
//! as well, does not pass `GITHUB_COPILOT_PROMPT_MODE_WORKSPACE_MCP` (the variable
//! that loads a repository's MCP sources) or any `GH_` / `GITHUB_` token variable,
//! and denies `gh`, `git push` and URL fetches. The login stays in the CLI's own
//! store.
//!
//! NOTHING HERE WAS CHECKED AGAINST THE REAL CLI. It was not installed and no
//! Copilot login was available where this was written, so every flag, event name
//! and error wording below is from memory of its documentation. The fixtures in
//! `fixtures/copilot/` are synthetic. docs/stages/s1659.md lists what the owner
//! has to confirm with `mason provider test`, and the first thing to confirm is
//! that `--output-format json` exists in the installed version: if it does not,
//! this adapter must not be used (terminal text is not scraped).
//!
//! No resume was seen working, so `caps.resume` is false and
//! [`CopilotAdapter::resume`] starts a fresh session whose prompt carries the note.

use crate::claude::{
    clip, launch_process, sanitized_env_for, AgentCommand, Dialect, ParseState, ResultInfo,
};
use mason_adapter_api::{
    netguard, AdapterError, AgentAdapter, AgentCaps, AgentEvent, BillingKind, Blocked, BlockedWhy,
    SessionHandle, SessionSpec, UsageModel, UsageSnapshot, Window, WindowSpec, WindowState,
};
use serde_json::{json, Value};
use std::path::PathBuf;

/// Only the CLI's own variables get through. `GH_*`, `GITHUB_*` (tokens) and the
/// workspace-MCP switch are not among them.
const PREFIXES: &[&str] = &["LC_", "COPILOT_"];

/// The CLI has no effort setting that was seen.
pub const EFFORT_LEVELS: [&str; 0] = [];

/// The free plan's one window: a month (its size is not published).
pub const MONTHLY: &str = "monthly";
const MONTH_SECS: u64 = 30 * 24 * 3600;

/// The variable that loads a repository's MCP sources in prompt mode: never passed.
pub const WORKSPACE_MCP_VAR: &str = "GITHUB_COPILOT_PROMPT_MODE_WORKSPACE_MCP";
/// The name GitHub's own MCP server goes by.
pub const GITHUB_MCP_SERVER: &str = "github-mcp-server";

/// What a read-only step (explore, review) may run: looking, never changing.
const READ_ONLY_SHELL: &[&str] = &[
    "ls",
    "cat",
    "head",
    "tail",
    "wc",
    "grep",
    "rg",
    "find",
    "git log",
    "git show",
    "git diff",
    "git status",
    "git blame",
    "git ls-files",
];

#[derive(Clone, Debug)]
pub struct CopilotAdapter {
    /// The `copilot` executable (or a scripted stand-in).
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

impl CopilotAdapter {
    pub fn new(
        bin: impl Into<PathBuf>,
        mcp_bin: impl Into<PathBuf>,
        state_dir: impl Into<PathBuf>,
    ) -> Self {
        CopilotAdapter {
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
            .join("copilot-mcp")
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
            "type": "local",
            "command": self.mcp_bin.display().to_string(),
            "args": [],
            "env": env,
            "tools": ["*"],
        }}});
        (path, text.to_string())
    }

    pub fn build_command(&self, spec: &SessionSpec) -> Result<AgentCommand, AdapterError> {
        let parent = self
            .parent_env
            .clone()
            .unwrap_or_else(|| std::env::vars().collect());
        let sock = spec.contract.as_ref().and_then(|c| c.sock());
        let mut env = sanitized_env_for(spec, parent, sock.as_deref(), PREFIXES);
        // Whatever the prefixes let through, the workspace MCP switch is never set.
        env.retain(|(k, _)| k != WORKSPACE_MCP_VAR);
        let base_url = env
            .iter()
            .find(|(k, _)| k == "COPILOT_PROVIDER_BASE_URL")
            .map(|(_, v)| v.as_str());
        netguard::check_endpoint("COPILOT_PROVIDER_BASE_URL", base_url)?;

        let (cfg, _) = self.mcp_config(spec);
        let mut args: Vec<String> = vec![
            "--output-format".into(),
            "json".into(),
            // GitHub's own MCP server off, and no other built-in one.
            "--disable-builtin-mcps".into(),
            "--disable-mcp-server".into(),
            GITHUB_MCP_SERVER.into(),
            // The MASON server is the only one added.
            "--additional-mcp-config".into(),
            format!("@{}", cfg.display()),
            // Nothing may ask: a permission not granted below is refused.
            "--no-ask-user".into(),
        ];
        let mut allow = |t: &str| args.extend(["--allow-tool".into(), t.to_string()]);
        allow("mason");
        if spec.step.read_only() {
            for c in READ_ONLY_SHELL {
                allow(&format!("shell({c})"));
            }
        } else {
            allow("write");
            allow("shell");
        }
        // Denials win over allows: no GitHub through `gh` or `git push`, no web.
        for t in ["shell(gh)", "shell(git push)", "url"] {
            args.extend(["--deny-tool".into(), t.into()]);
        }
        if spec.step.read_only() {
            args.extend(["--deny-tool".into(), "write".into()]);
        }
        // The account's model; with none given the CLI picks the plan's.
        if let Some(m) = &spec.model {
            args.extend(["--model".into(), m.clone()]);
        }
        // The prompt is an argument of `-p`: the CLI was not seen reading it from stdin.
        args.extend([
            "-p".into(),
            format!(
                "{}\n\n{}",
                crate::prompt_lead(&self.signing, spec),
                spec.prompt
            ),
        ]);
        Ok(AgentCommand {
            program: self.bin.clone(),
            args,
            env,
            cwd: spec.workdir.clone(),
            stdin: String::new(),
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
        launch_process(self.host.as_ref(), cmd, &spec, Dialect::Copilot)
    }
}

impl AgentAdapter for CopilotAdapter {
    fn name(&self) -> &'static str {
        "copilot"
    }

    // The `..default()` is needless until the batch's other task adds fields.
    #[allow(clippy::needless_update)]
    fn capabilities(&self) -> AgentCaps {
        AgentCaps {
            resume: false,
            mcp: true,
            effort_levels: vec![],
            // The CLI counts premium requests, not tokens: no Tokens event is ever sent.
            usage_reports: false,
            plan_reports: false,
            text_deltas: false,
            // Not known, so the prompt carries the project's instructions (decision 1617).
            reads_instructions: vec![],
            skills: false,
            guard_hook: false,
            // Fields other tasks add (read-only mode, model on resume, model list) keep
            // their defaults, so this builds with or without them.
            ..AgentCaps::default()
        }
    }

    /// One monthly window, known only once a refusal says it is used up: the CLI
    /// reports no figure for what is left.
    fn usage_model(&self, _billing: BillingKind) -> UsageModel {
        UsageModel {
            windows: vec![WindowSpec::new(MONTHLY, "Month", Some(MONTH_SECS))],
            utilization: false,
            overage: false,
            spend: false,
        }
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
            .map(|id| crate::hosted::attach_as(h, id, &spec, Dialect::Copilot)))
    }
}

/// What a failure message says about the provider, in the terms the shared
/// classifier knows: a status code, and a reset time spelled `resets <when>`.
/// Credit exhaustion is a 429 (a hold until the monthly reset), a login problem a
/// 401, an outage a 503.
fn failure(msg: &str) -> ResultInfo {
    let low = msg.to_lowercase();
    let status = if low.contains("quota")
        || low.contains("premium request")
        || low.contains("monthly limit")
        || low.contains("credits")
        || low.contains("rate limit")
        || low.contains("429")
    {
        Some(429)
    } else if low.contains("not logged in")
        || low.contains("log in")
        || low.contains("login")
        || low.contains("sign in")
        || low.contains("not authenticated")
        || low.contains("authentication")
        || low.contains("401")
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
    let text = [
        "resets on ",
        "resets in ",
        "resets at ",
        "reset after ",
        "resets ",
    ]
    .iter()
    .find_map(|k| low.find(k).map(|i| (k, i)))
    .map_or_else(
        || msg.to_string(),
        |(k, i)| {
            // The reset phrase is restated in the form the classifier reads, once.
            let when = msg[i + k.len()..].trim().trim_end_matches('.');
            format!("{} · resets {when}", msg[..i].trim_end())
        },
    );
    ResultInfo {
        is_error: true,
        text,
        api_error_status: status,
    }
}

/// A refusal is the only usage signal in the stream. One that names the allowance
/// is the free plan's one window (the month) used up, with no utilization or reset
/// time beyond what the text says; any other refusal is reported as it was said.
fn limit_snapshot(st: &mut ParseState, msg: &str) -> Option<AgentEvent> {
    if failure(msg).api_error_status != Some(429) {
        return None;
    }
    let low = msg.to_lowercase();
    let allowance = ["quota", "premium request", "monthly", "credits"]
        .iter()
        .any(|k| low.contains(k));
    let snap = UsageSnapshot {
        windows: if allowance {
            vec![Window {
                id: MONTHLY.into(),
                label: "Month".into(),
                length_secs: Some(MONTH_SECS),
                utilization: None,
                resets_at: None,
                state: WindowState::Blocked,
            }]
        } else {
            vec![]
        },
        blocked: Some(Blocked {
            why: if allowance {
                BlockedWhy::Window(MONTHLY.into())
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

/// Parse one `--output-format json` line. Unknown or malformed lines yield nothing.
pub fn parse_line(line: &str, st: &mut ParseState) -> Vec<AgentEvent> {
    let Ok(v) = serde_json::from_str::<Value>(line) else {
        return vec![];
    };
    let d = &v["data"];
    let mut out = vec![];
    match v["type"].as_str() {
        Some("session.start") => {
            st.session_id = d["sessionId"].as_str().map(String::from);
            if let Some(m) = d["selectedModel"].as_str().filter(|m| !m.is_empty()) {
                out.push(AgentEvent::Model(m.to_string()));
            }
        }
        Some("assistant.message") => {
            if let Some(t) = d["content"].as_str().filter(|t| !t.is_empty()) {
                out.push(AgentEvent::Text(t.to_string()));
            }
        }
        Some("tool.execution_start") => {
            let tool = d["toolName"].as_str().unwrap_or("?");
            let name = match d["mcpServerName"].as_str() {
                Some(s) => format!("mcp__{s}__{tool}"),
                None => tool.to_string(),
            };
            out.push(AgentEvent::ToolCall {
                summary: clip(&format!("Using {tool}"), 200),
                name,
            });
        }
        Some("session.error") if st.result.is_none() => {
            let m = d["message"].as_str().unwrap_or("error");
            st.result = Some(failure(m));
            out.extend(limit_snapshot(st, m));
        }
        // A warning does not end the run.
        Some("session.warning") => {}
        Some("result") => {
            if st.session_id.is_none() {
                st.session_id = v["sessionId"].as_str().map(String::from);
            }
            if v["exitCode"].as_i64().unwrap_or(0) == 0 {
                // The CLI counts premium requests, not tokens: no figure is invented.
                st.result = Some(ResultInfo {
                    is_error: false,
                    text: String::new(),
                    api_error_status: None,
                });
            } else if st.result.is_none() {
                let m = v["error"]["message"].as_str().unwrap_or("the run failed");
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

    fn parse(name: &str) -> (Vec<AgentEvent>, ParseState) {
        let text = std::fs::read_to_string(format!(
            "{}/fixtures/copilot/{name}",
            env!("CARGO_MANIFEST_DIR")
        ))
        .unwrap();
        let mut st = ParseState::new(Dialect::Copilot);
        let ev = text
            .lines()
            .flat_map(|l| crate::claude::parse_line(l, &mut st))
            .collect();
        (ev, st)
    }

    #[test]
    fn a_plain_run_has_text_and_a_model_and_no_invented_figures() {
        let (ev, st) = parse("plain.jsonl");
        assert_eq!(st.session_id.as_deref(), Some("copilot-session-1"));
        assert!(ev
            .iter()
            .any(|e| matches!(e, AgentEvent::Model(m) if m == "gpt-5-mini")));
        assert!(ev
            .iter()
            .any(|e| matches!(e, AgentEvent::Text(t) if t == "pong")));
        assert!(!ev.iter().any(|e| matches!(e, AgentEvent::Tokens(_))));
        assert_eq!(final_outcome(&st, false, Some(0), ""), Outcome::NoResult);
        assert_eq!(final_outcome(&st, true, Some(0), ""), Outcome::Accepted);
    }

    #[test]
    fn credit_exhaustion_is_a_hold_with_the_reset_and_blocks_the_month() {
        let (ev, st) = parse("credits_exhausted.jsonl");
        assert_eq!(
            final_outcome(&st, false, Some(1), ""),
            Outcome::UsageLimit {
                resets_at: Some("January 1, 2027".into())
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
        let w = snaps[0].window(MONTHLY).unwrap();
        assert_eq!(
            (w.state, w.utilization, w.resets_at),
            (WindowState::Blocked, None, None)
        );
        assert_eq!(
            snaps[0].blocked.as_ref().unwrap().why,
            BlockedWhy::Window(MONTHLY.into())
        );
    }

    #[test]
    fn a_login_error_is_not_logged_in() {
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
        assert_eq!(names, ["shell", "mcp__mason__submit_plan"]);
        assert_eq!(final_outcome(&st, true, Some(0), ""), Outcome::Accepted);
    }

    #[test]
    fn no_result_at_all_is_a_crash_and_junk_is_ignored() {
        let mut st = ParseState::new(Dialect::Copilot);
        assert!(crate::claude::parse_line("not json", &mut st).is_empty());
        assert!(crate::claude::parse_line("{\"type\":\"other\"}", &mut st).is_empty());
        assert!(matches!(
            final_outcome(&st, false, Some(139), "segfault"),
            Outcome::Crash { .. }
        ));
    }

    fn spec(step: StepKind) -> SessionSpec {
        let mut s = SessionSpec::new(step, "do it", "/work");
        s.model = Some("gpt-5-mini".into());
        s
    }

    fn adapter() -> CopilotAdapter {
        let mut a = CopilotAdapter::new("copilot", "/bin/mason-mcp", "/state");
        a.parent_env = Some(vec![
            ("PATH".into(), "/usr/bin".into()),
            ("COPILOT_HOME".into(), "/h".into()),
            ("OPENAI_API_KEY".into(), "no".into()),
            ("GITHUB_TOKEN".into(), "no".into()),
            ("GH_TOKEN".into(), "no".into()),
            (WORKSPACE_MCP_VAR.into(), "true".into()),
        ]);
        a
    }

    #[test]
    fn a_writing_session_carries_the_accounts_line_and_a_resume_too() {
        let mut a = adapter();
        let credit = mason_adapter_api::credit::Credit::parse("Qwen4 <noreply@qwen.ai>").unwrap();
        let line = "`Co-Authored-By: Qwen4 <noreply@qwen.ai>`";
        a.signing = mason_adapter_api::credit::Signing::As(credit);
        let prompt = |sp: &SessionSpec| a.build_command(sp).unwrap().args.pop().unwrap();
        assert!(prompt(&spec(StepKind::Develop)).contains(line));
        // A resume is a fresh start whose prompt ends with the note.
        let mut again = spec(StepKind::Develop);
        again.prompt = "do it\n\nNote from MASON:\ncarry on".into();
        assert!(prompt(&again).contains(line));
        assert!(!prompt(&spec(StepKind::Explore)).contains("Co-Authored-By"));
    }

    #[test]
    fn the_github_server_is_off_and_no_workspace_mcp_is_loaded() {
        for step in [StepKind::Explore, StepKind::Develop] {
            let c = adapter().build_command(&spec(step)).unwrap();
            let a = c.args.join(" ");
            assert!(a.contains("--disable-builtin-mcps"), "{a}");
            assert!(a.contains("--disable-mcp-server github-mcp-server"), "{a}");
            let want = format!(
                "--additional-mcp-config @{}",
                PathBuf::from("/state")
                    .join("copilot-mcp")
                    .join(format!("{}-", step.name()))
                    .display()
            );
            assert!(a.contains(&want), "{a}");
            assert!(!c.env.iter().any(|(k, _)| k == WORKSPACE_MCP_VAR));
            assert!(!c.env.iter().any(|(k, _)| k.starts_with("GH")));
            for t in ["shell(gh)", "shell(git push)", "url"] {
                assert!(a.contains(&format!("--deny-tool {t}")), "{t}: {a}");
            }
        }
        let (path, text) = adapter().mcp_config(&spec(StepKind::Explore));
        assert!(path.starts_with("/state/copilot-mcp"));
        let v: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(v["mcpServers"].as_object().unwrap().len(), 1);
        assert_eq!(v["mcpServers"]["mason"]["command"], "/bin/mason-mcp");
        assert_eq!(
            v["mcpServers"]["mason"]["env"]["MASON_STEP_KIND"],
            "explore"
        );
    }

    #[test]
    fn permissions_follow_the_step_kind() {
        for step in [StepKind::Explore, StepKind::Review] {
            let a = adapter().build_command(&spec(step)).unwrap().args.join(" ");
            assert!(a.contains("--deny-tool write"), "{a}");
            assert!(a.contains("--allow-tool mason"));
            assert!(a.contains("--allow-tool shell(git diff)"));
            assert!(!a.contains("--allow-tool write"));
            assert!(!a.contains("--allow-tool shell "), "{a}");
        }
        let d = adapter()
            .build_command(&spec(StepKind::Develop))
            .unwrap()
            .args
            .join(" ");
        assert!(d.contains("--allow-tool write") && d.contains("--allow-tool shell "));
        assert!(!d.contains("--deny-tool write"));
        assert!(d.contains("--no-ask-user") && d.contains("--output-format json"));
    }

    #[test]
    fn the_model_is_the_accounts_and_the_prompt_leads_with_the_preamble() {
        let c = adapter().build_command(&spec(StepKind::Explore)).unwrap();
        assert!(c.args.join(" ").contains("--model gpt-5-mini"));
        let p = c.args.iter().position(|a| a == "-p").unwrap();
        assert!(c.args[p + 1].ends_with("do it"));
        assert!(c.stdin.is_empty());
        let mut s = spec(StepKind::Explore);
        s.model = None;
        let c = adapter().build_command(&s).unwrap();
        assert!(!c.args.iter().any(|a| a == "--model"));
    }

    #[test]
    fn only_the_providers_variables_get_through() {
        let c = adapter().build_command(&spec(StepKind::Explore)).unwrap();
        let has = |k: &str| c.env.iter().any(|(e, _)| e == k);
        assert!(has("PATH") && has("COPILOT_HOME"));
        assert!(!has("OPENAI_API_KEY") && !has("GITHUB_TOKEN") && !has("GH_TOKEN"));
    }

    #[test]
    fn capabilities_say_no_resume_and_one_monthly_window() {
        let c = adapter().capabilities();
        assert!(!c.resume && c.mcp && c.effort_levels.is_empty());
        let m = adapter().usage_model(BillingKind::Subscription);
        assert_eq!(m.windows[0].id, MONTHLY);
        assert!(!m.utilization);
    }
}
