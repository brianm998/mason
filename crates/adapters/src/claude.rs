// SPDX-License-Identifier: GPL-3.0-or-later

//! The Claude Code adapter: builds the CLI command, sanitizes its environment,
//! and turns its `stream-json` output into [`AgentEvent`]s.
//!
//! Command construction and stream parsing are pure and unit-tested against
//! captured fixtures. Launching is a thin step on top, so a later stage can
//! run the same command under a step host.

use crate::instructions;
use crate::skills::{self, Skills};
use mason_adapter_api::contract::preamble;
use mason_adapter_api::editcheck::{EditCheck, Policy as EditPolicy};
use mason_adapter_api::{
    netguard, AdapterError, AgentAdapter, AgentCaps, AgentEvent, BillingKind, Blocked, BlockedWhy,
    Canceller, Outcome, Overage, OverageState, PlanItem, PlanStatus, SessionHandle, SessionSpec,
    StepKind, TokenReport, UsageModel, UsageSnapshot, Window, WindowSpec, WindowState,
};
use mason_platform::process::{signal_group, spawn_group, Signal};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

/// Environment variables passed through to the agent. Anything else, notably
/// every git host credential, SSH agent and cloud key, is dropped (Part 6).
/// `ANTHROPIC_*` and `CLAUDE_*` are provider configuration the CLI needs.
const PASS: &[&str] = &[
    "PATH", "HOME", "USER", "LOGNAME", "SHELL", "LANG", "LC_ALL", "TMPDIR", "TERM", "TZ",
];
const PASS_PREFIX: &[&str] = &["LC_", "ANTHROPIC_", "CLAUDE_"];
/// What a Windows program needs besides [`PASS`]: without `SystemRoot` Winsock loads no
/// socket provider, so nothing in the session can reach the contract socket.
const PASS_WINDOWS: &[&str] = &[
    "SystemRoot",
    "SystemDrive",
    "windir",
    "ComSpec",
    "PATHEXT",
    "TEMP",
    "TMP",
    "USERPROFILE",
    "APPDATA",
    "LOCALAPPDATA",
];

/// Whether the agent inherits the variable `name`. Windows ignores case in names.
fn passes(name: &str, windows: bool) -> bool {
    if windows {
        PASS.iter()
            .chain(PASS_WINDOWS)
            .any(|p| p.eq_ignore_ascii_case(name))
    } else {
        PASS.contains(&name)
    }
}

/// The variables that say who the agent is. When the env file sets one of them, none
/// of them is inherited: an inherited `ANTHROPIC_API_KEY` would otherwise outrank the
/// file's OAuth token.
const CREDENTIALS: &[&str] = &[
    "ANTHROPIC_API_KEY",
    "ANTHROPIC_AUTH_TOKEN",
    "CLAUDE_CODE_OAUTH_TOKEN",
];

/// The `ANTHROPIC_*` and `CLAUDE_*` settings of an env file: `NAME=value` lines, with
/// an optional `export` and optional quotes. Comments, empty values and other names
/// are skipped. This is not a shell: nothing is expanded.
fn parse_env_file(text: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = vec![];
    for line in text.lines() {
        let line = line.trim();
        let line = line.strip_prefix("export ").unwrap_or(line);
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let (k, v) = (k.trim(), v.trim());
        if !(k.starts_with("ANTHROPIC_") || k.starts_with("CLAUDE_"))
            || !k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        {
            continue;
        }
        let quoted = ['"', '\''].into_iter().find_map(|q| {
            let rest = v.strip_prefix(q)?;
            rest.find(q).map(|end| &rest[..end])
        });
        let v = match quoted {
            Some(v) => v,
            None => v.split_whitespace().next().unwrap_or(""),
        };
        if v.is_empty() {
            continue;
        }
        out.retain(|(ek, _)| ek != k);
        out.push((k.to_string(), v.to_string()));
    }
    out
}

/// `parent` with the settings of the env file at `path` laid over it. No file leaves
/// `parent` alone, so the CLI uses its own login.
fn with_env_file(
    mut parent: Vec<(String, String)>,
    path: &Path,
) -> Result<Vec<(String, String)>, AdapterError> {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(parent),
        Err(e) => {
            return Err(AdapterError::Other(format!(
                "cannot read {}: {e}",
                path.display()
            )))
        }
    };
    let file = parse_env_file(&text);
    let replaces_login = file.iter().any(|(k, _)| CREDENTIALS.contains(&k.as_str()));
    parent.retain(|(k, _)| {
        !(file.iter().any(|(f, _)| f == k) || replaces_login && CREDENTIALS.contains(&k.as_str()))
    });
    parent.extend(file);
    Ok(parent)
}

/// The environment the agent gets: an allowlist from `parent`, then fixed
/// hardening, then the step's own `spec.env`.
pub fn sanitized_env(
    spec: &SessionSpec,
    parent: impl IntoIterator<Item = (String, String)>,
    contract_sock: Option<&Path>,
) -> Vec<(String, String)> {
    sanitized_env_for(spec, parent, contract_sock, PASS_PREFIX)
}

/// [`sanitized_env`] with the provider's own variable prefixes (`OPENAI_`,
/// `CODEX_` for Codex): the same allowlist and hardening, a different provider.
pub fn sanitized_env_for(
    spec: &SessionSpec,
    parent: impl IntoIterator<Item = (String, String)>,
    contract_sock: Option<&Path>,
    prefixes: &[&str],
) -> Vec<(String, String)> {
    let prefixes: Vec<&str> = std::iter::once("LC_")
        .chain(prefixes.iter().copied().filter(|p| *p != "LC_"))
        .collect();
    let parent: Vec<(String, String)> = parent.into_iter().collect();
    // Under the coverage job the agent, and what it starts, keep writing where the job reads.
    let profile = mason_platform::process::coverage_profile(&|k| {
        parent.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone())
    });
    let mut env: Vec<(String, String)> = parent
        .into_iter()
        .filter(|(k, _)| passes(k, cfg!(windows)) || prefixes.iter().any(|p| k.starts_with(p)))
        .collect();
    let mut set = |k: &str, v: String| {
        env.retain(|(ek, _)| ek != k);
        env.push((k.to_string(), v));
    };
    if let Some((k, v)) = profile {
        set(&k, v);
    }
    // No prompts, no credentials, and git cannot reach any remote.
    set("GIT_TERMINAL_PROMPT", "0".into());
    set("GIT_ASKPASS", "/usr/bin/false".into());
    set("GIT_ALLOW_PROTOCOL", "file".into());
    set("GIT_CONFIG_NOSYSTEM", "1".into());
    set("NO_COLOR", "1".into());
    set("DISABLE_AUTOUPDATER", "1".into());
    // Explicit, never the CLI's default.
    set(
        "MCP_TOOL_TIMEOUT",
        spec.tool_timeout.as_millis().to_string(),
    );
    // The CLI also aborts a tool that is silent for 30 minutes, whatever the
    // timeout above says, and the check it gave up on goes on running.
    set(
        "CLAUDE_CODE_MCP_TOOL_IDLE_TIMEOUT",
        spec.tool_timeout.as_millis().to_string(),
    );
    set("MASON_STEP_KIND", spec.step.name().into());
    if let Some(s) = contract_sock {
        set("MASON_CONTRACT_SOCK", s.display().to_string());
        if let Some(t) = spec.contract.as_ref().and_then(|c| c.token()) {
            set("MASON_CONTRACT_TOKEN", t);
        }
    }
    for (k, v) in &spec.env {
        set(k, v.clone());
    }
    env
}

/// The owner's Claude configuration directory, as the session will see it.
fn claude_config_dir(env: &[(String, String)]) -> Option<PathBuf> {
    let get = |k: &str| {
        env.iter()
            .find(|(ek, v)| ek == k && !v.is_empty())
            .map(|(_, v)| PathBuf::from(v))
    };
    get("CLAUDE_CONFIG_DIR").or_else(|| get("HOME").map(|h| h.join(".claude")))
}

/// The efforts this provider's CLI accepts.
pub const EFFORT_LEVELS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];

/// Everything needed to launch the CLI, with no side effects.
#[derive(Clone, Debug, PartialEq)]
pub struct AgentCommand {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub cwd: PathBuf,
    /// Written to the CLI's stdin: the prompt, or the resume note.
    pub stdin: String,
}

#[derive(Clone, Debug)]
pub struct ClaudeAdapter {
    /// The `claude` executable (or a scripted stand-in).
    pub bin: PathBuf,
    /// The MCP bridge executable that exposes the step contract.
    pub mcp_bin: PathBuf,
    /// Where per-session MCP config files are written (not the worktree).
    pub state_dir: PathBuf,
    /// The environment to filter. Defaults to this process's.
    pub parent_env: Option<Vec<(String, String)>>,
    /// A `claude.env` holding the credentials, read again for every session that
    /// starts or resumes, so a renewed token needs no restart.
    pub env_file: Option<PathBuf>,
    /// A credits account (task 1640): the session runs on the Console organization's
    /// `ANTHROPIC_API_KEY` from the env file and never on a plan's OAuth token, which
    /// would draw from subscription limits instead of the credits.
    pub api_key_only: bool,
    /// Run the CLI under a step host (so it survives the controller).
    pub host: Option<crate::hosted::HostLaunch>,
    /// Run the CLI under an OS sandbox (off by default).
    pub sandbox: Option<crate::sandbox::SandboxPolicy>,
    /// The allowlist proxy the sandbox points at (s1413), kept running as long as
    /// the adapter is.
    pub egress: Option<std::sync::Arc<crate::egress::Proxy>>,
    /// The skills a session may use (s1153): the project's, and whether the owner's.
    pub skills: Skills,
    /// Whether sessions load the auto-memory index the CLI keeps for the owner's
    /// interactive sessions (`[agent] user_memory`, decision 4283).
    pub user_memory: bool,
    /// The project's `[edit_check]` (s1427): empty, the sessions get no such hooks.
    pub edit_checks: Vec<EditCheck>,
    /// A local model's base URL (task 1635, no `/v1`): the session is pointed at it with a
    /// placeholder token, and inherited Anthropic credentials are removed.
    pub local_base_url: Option<String>,
    /// How a session that may write signs its commits (task 4741).
    pub signing: mason_adapter_api::credit::Signing,
}

/// Settings of the owner's own Anthropic login that a local model session must not see.
fn is_anthropic_login(k: &str) -> bool {
    matches!(
        k,
        "ANTHROPIC_API_KEY"
            | "ANTHROPIC_AUTH_TOKEN"
            | "ANTHROPIC_BASE_URL"
            | "ANTHROPIC_MODEL"
            | "ANTHROPIC_SMALL_FAST_MODEL"
            | "CLAUDE_CODE_OAUTH_TOKEN"
    ) || k.starts_with("CLAUDE_CODE_USE_")
        || k.starts_with("ANTHROPIC_DEFAULT_")
}

/// The token a local server is given when its env file names none.
pub const LOCAL_PLACEHOLDER_TOKEN: &str = "mason-local";

static SESSION_COUNTER: AtomicU64 = AtomicU64::new(0);

impl ClaudeAdapter {
    pub fn new(
        bin: impl Into<PathBuf>,
        mcp_bin: impl Into<PathBuf>,
        state_dir: impl Into<PathBuf>,
    ) -> Self {
        ClaudeAdapter {
            bin: bin.into(),
            mcp_bin: mcp_bin.into(),
            state_dir: state_dir.into(),
            parent_env: None,
            env_file: None,
            api_key_only: false,
            host: None,
            sandbox: None,
            egress: None,
            skills: Skills::default(),
            user_memory: false,
            edit_checks: vec![],
            local_base_url: None,
            signing: Default::default(),
        }
    }

    pub fn with_host(mut self, h: crate::hosted::HostLaunch) -> Self {
        self.host = Some(h);
        self
    }

    fn parent(&self) -> Vec<(String, String)> {
        self.parent_env
            .clone()
            .unwrap_or_else(|| std::env::vars().collect())
    }

    /// The note for a model name this adapter drops because it belongs to another provider.
    pub fn foreign_note(&self, spec: &SessionSpec) -> Option<String> {
        if self.local_base_url.is_some() {
            return None;
        }
        let m = spec.model.as_deref()?;
        let owner = mason_adapter_api::foreign_model("claude-code", m)?;
        Some(mason_adapter_api::foreign_model_note("claude", m, owner))
    }

    pub fn build_command(
        &self,
        spec: &SessionSpec,
        resume: Option<(&str, &str)>,
    ) -> Result<AgentCommand, AdapterError> {
        let sock = spec.contract.as_ref().and_then(|c| c.sock());
        let mut parent = self.parent();
        if self.api_key_only {
            parent.retain(|(k, _)| !CREDENTIALS.contains(&k.as_str()));
        }
        if self.local_base_url.is_some() {
            parent.retain(|(k, _)| !is_anthropic_login(k));
        }
        if let Some(f) = &self.env_file {
            parent = with_env_file(parent, f)?;
        }
        if self.api_key_only {
            parent.retain(|(k, _)| k == "ANTHROPIC_API_KEY" || !CREDENTIALS.contains(&k.as_str()));
            if !parent.iter().any(|(k, _)| k == "ANTHROPIC_API_KEY") {
                return Err(AdapterError::Other(
                    "a credits account needs ANTHROPIC_API_KEY (the Console organization's key) in its env file"
                        .into(),
                ));
            }
        }
        let mut env = sanitized_env(spec, parent, sock.as_deref());
        if let Some(url) = &self.local_base_url {
            fn put(env: &mut Vec<(String, String)>, k: &str, v: &str) {
                env.retain(|(ek, _)| ek != k);
                env.push((k.to_string(), v.to_string()));
            }
            put(&mut env, "ANTHROPIC_BASE_URL", url);
            // A login the account's own env file gave stands; else a placeholder.
            if !env
                .iter()
                .any(|(k, _)| k == "ANTHROPIC_AUTH_TOKEN" || k == "ANTHROPIC_API_KEY")
            {
                put(&mut env, "ANTHROPIC_AUTH_TOKEN", LOCAL_PLACEHOLDER_TOKEN);
            }
            // Every model alias the CLI might reach for is the local one, so it never asks
            // the server for a Claude model name.
            if let Some(m) = &spec.model {
                for k in [
                    "ANTHROPIC_DEFAULT_HAIKU_MODEL",
                    "ANTHROPIC_DEFAULT_SONNET_MODEL",
                    "ANTHROPIC_DEFAULT_OPUS_MODEL",
                    "ANTHROPIC_SMALL_FAST_MODEL",
                ] {
                    put(&mut env, k, m);
                }
            }
            put(&mut env, "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1");
        }
        // What the command guard lets a recursive `rm` reach (s1107). Set last, so a
        // project's agent_env cannot widen it.
        for (k, dir) in [
            ("MASON_GUARD_WORKTREE", &spec.workdir),
            ("MASON_GUARD_STATE", &self.state_dir),
        ] {
            env.retain(|(ek, _)| ek != k);
            env.push((k.to_string(), dir.display().to_string()));
        }
        let base_url = env
            .iter()
            .find(|(k, _)| k == "ANTHROPIC_BASE_URL")
            .map(|(_, v)| v.as_str());
        netguard::check_endpoint("ANTHROPIC_BASE_URL", base_url)?;

        let mut args: Vec<String> = [
            "-p",
            "--verbose",
            "--output-format",
            "stream-json",
            // Each message then ends with a `message_delta` holding its true output
            // figure; without it the stream's output count stays far too low until
            // the final `result`. The extra `stream_event` lines are kept out of the
            // output counts (`mason_core::progress`).
            "--include-partial-messages",
            "--strict-mcp-config",
        ]
        .map(String::from)
        .to_vec();
        if let Some(m) = &spec.model {
            // A codex model name never reaches this CLI: it runs its default (task 2961).
            if self.local_base_url.is_some()
                || mason_adapter_api::foreign_model("claude-code", m).is_none()
            {
                args.extend(["--model".into(), m.clone()]);
            }
        }
        if let Some(e) = &spec.effort {
            args.extend(["--effort".into(), e.clone()]);
        }
        if let Some((id, _)) = resume {
            args.extend(["--resume".into(), id.into()]);
        }

        let mcp_path = self.write_mcp_config(spec, sock.as_deref())?;
        args.extend(["--mcp-config".into(), mcp_path.display().to_string()]);
        // Exported into this session's own directory, from what the daemon read on
        // the base commit (s1153).
        let skills = skills::prepare(
            &self.skills,
            mcp_path.parent().unwrap_or(&self.state_dir),
            &spec.workdir,
            claude_config_dir(&env).as_deref(),
        )
        .map_err(AdapterError::Spawn)?;
        if let Some(dir) = &skills.plugin_dir {
            args.extend(["--plugin-dir".into(), dir.display().to_string()]);
        }
        // The instruction files go in the system prompt, which the agents of a project
        // read from one cache entry (decision 4336). A judging step gets the owner's file
        // only. A resume follows what its conversation began with.
        let config = claude_config_dir(&env);
        let project = (!reads_user_settings_only(spec.step)).then_some(spec.workdir.as_path());
        let disabled = env.iter().any(|(k, v)| {
            matches!(
                k.as_str(),
                "CLAUDE_CODE_DISABLE_CLAUDE_MDS" | "CLAUDE_CODE_SIMPLE"
            ) && !v.is_empty()
        });
        let carried = config
            .as_deref()
            .filter(|_| !disabled)
            .and_then(|c| Some((c, instructions::carried(c, project)?)))
            .filter(|(c, carried)| resume.is_none_or(|(id, _)| carried.recorded_in(c, id)))
            .map(|(_, carried)| carried);
        // Added to the project's and the owner's settings, not in place of them.
        let excluded = carried.as_ref().map_or(&[][..], |c| &c.files);
        let settings = self.write_settings(&mcp_path, &skills, spec, excluded)?;
        args.extend(["--settings".into(), settings.display().to_string()]);

        // Built-in tools: read-only steps get no way to change the tree.
        let builtins: &[&str] = if spec.step.read_only() {
            &["Read", "Grep", "Glob", "TodoWrite", "Skill"]
        } else {
            &[
                "Read",
                "Grep",
                "Glob",
                "Edit",
                "Write",
                "Bash",
                "TodoWrite",
                "Skill",
            ]
        };
        args.extend(["--tools".into(), builtins.join(",")]);
        let mut allowed: Vec<String> = builtins.iter().map(|s| s.to_string()).collect();
        let offered: Vec<String> = match &spec.tools {
            Some(t) => t.clone(),
            None => spec.step.tools().iter().map(|s| s.to_string()).collect(),
        };
        allowed.extend(offered.iter().map(|t| format!("mcp__mason__{t}")));
        args.push("--allowedTools".into());
        args.extend(allowed);
        // Belt and braces on top of the missing credentials and the git
        // protocol restriction: no remote git and no raw network tools.
        args.push("--disallowedTools".into());
        args.extend(
            [
                "Bash(git push:*)",
                "Bash(git fetch:*)",
                "Bash(git pull:*)",
                "Bash(git clone:*)",
                "Bash(git remote:*)",
                "Bash(curl:*)",
                "Bash(wget:*)",
                "WebFetch",
                "WebSearch",
            ]
            .map(String::from),
        );
        // An owner chat the owner made read-only runs in the CLI's own plan mode; MASON adds no
        // guard of its own for it.
        let mode = match spec.access {
            Some(mason_adapter_api::Access::ReadOnly) => "plan",
            _ => "dontAsk",
        };
        args.extend(["--permission-mode".into(), mode.into()]);
        // The owner's own user-level settings and instructions apply to their agents (their
        // choice, docs/decisions/0003; user-level hooks run too). Their auto-memory index
        // does not (decision 4283). A session that judges
        // what a develop agent wrote loads nothing else: the worktree's `.claude/settings*.json`
        // and `CLAUDE.md` are the agent's own writing (decision 2313). MASON's guard hooks come
        // in through `--settings`, which this does not touch.
        if reads_user_settings_only(spec.step) {
            args.extend(["--setting-sources".into(), "user".into()]);
        }
        match &carried {
            // A file, so its length is not an argument's.
            Some(c) => {
                let path = mcp_path.with_file_name("system_prompt.md");
                std::fs::write(&path, preamble(spec.step) + &c.text)
                    .map_err(AdapterError::Spawn)?;
                args.extend([
                    "--append-system-prompt-file".into(),
                    path.display().to_string(),
                ]);
            }
            None => args.extend(["--append-system-prompt".into(), preamble(spec.step)]),
        }

        let stdin = match resume {
            Some((_, note)) => note.to_string(),
            None => spec.prompt.clone(),
        };
        Ok(AgentCommand {
            program: self.bin.clone(),
            args,
            env,
            cwd: spec.workdir.clone(),
            stdin,
        })
    }

    fn write_mcp_config(
        &self,
        spec: &SessionSpec,
        sock: Option<&Path>,
    ) -> Result<PathBuf, AdapterError> {
        let n = SESSION_COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = self.state_dir.join(format!("{}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).map_err(AdapterError::Spawn)?;
        let mut env = json!({"MASON_STEP_KIND": spec.step.name()});
        if let Some(t) = &spec.tools {
            env["MASON_TOOLS"] = json!(t.join(","));
        }
        if let Some(s) = sock {
            env["MASON_CONTRACT_SOCK"] = json!(s.display().to_string());
            if let Some(t) = spec.contract.as_ref().and_then(|c| c.token()) {
                env["MASON_CONTRACT_TOKEN"] = json!(t);
            }
        }
        let cfg = json!({"mcpServers": {"mason": {
            "command": self.mcp_bin.display().to_string(), "args": [], "env": env}}});
        let path = dir.join("mcp.json");
        // It holds the session's contract token: the owner alone reads it.
        let mut o = std::fs::OpenOptions::new();
        o.write(true).create(true).truncate(true);
        mason_platform::fs::owner_only(&mut o);
        {
            use std::io::Write;
            let mut f = o.open(&path).map_err(AdapterError::Spawn)?;
            f.write_all(cfg.to_string().as_bytes())
                .map_err(AdapterError::Spawn)?;
        }
        Ok(path)
    }

    /// The settings file beside `mcp.json`. It puts the command guard (`mason hook
    /// guard`, s1107) in front of every Bash call and the skill guard (`mason hook
    /// skill`, s1153) in front of every Skill call, and carries what `skills` turns off.
    /// It also turns auto-memory off unless `user_memory` is set, and excludes the
    /// instruction files the system prompt already carries.
    /// `mason` is the binary installed next to the MCP bridge. A guard that cannot run
    /// refuses the call (exit 2): any other failure of a hook lets it through.
    fn write_settings(
        &self,
        mcp_path: &Path,
        skills: &skills::Prepared,
        spec: &SessionSpec,
        excluded: &[PathBuf],
    ) -> Result<PathBuf, AdapterError> {
        let workdir = &spec.workdir;
        let quote = |p: &Path| format!("'{}'", p.display().to_string().replace('\'', "'\\''"));
        let mason = quote(
            &self
                .mcp_bin
                .with_file_name(format!("mason{}", std::env::consts::EXE_SUFFIX)),
        );
        let policy = mcp_path.with_file_name("skills.json");
        std::fs::write(&policy, skills.policy.to_json().to_string())
            .map_err(AdapterError::Spawn)?;
        let guard = |args: String, what: &str, tool: &str| {
            format!(
                "{mason} hook {args} || {{ echo 'MASON: the {what} guard could not run, so {tool} \
                 is refused' >&2; exit 2; }}"
            )
        };
        let hook = |matcher: &str, command: String| json!({"matcher": matcher, "hooks": [{"type": "command", "command": command}]});
        let mut settings = Value::Object(skills.settings.clone());
        // The CLI has it on by default, and `--setting-sources` does not stop it.
        if !self.user_memory {
            settings["autoMemoryEnabled"] = json!(false);
        }
        // The CLI credits the model it knows; for one it does not (a local model) the
        // account names the line.
        if let mason_adapter_api::credit::Signing::As(c) = &self.signing {
            if crate::may_commit(spec) {
                settings["attribution"]["commit"] = json!(c.line());
            }
        }
        if !excluded.is_empty() {
            settings["claudeMdExcludes"] =
                excluded.iter().map(|p| p.display().to_string()).collect();
        }
        settings["hooks"] = json!({"PreToolUse": [
            hook("Bash", guard("guard".into(), "command", "Bash")),
            hook(
                "Skill",
                guard(format!("skill --policy {}", quote(&policy)), "skill", "Skill"),
            ),
            // The write-time rules (s1152). Unlike the guards it fails open.
            hook("Edit|Write|MultiEdit", format!("{mason} hook edit")),
        ]});
        if !self.edit_checks.is_empty() {
            let policy = mcp_path.with_file_name("edit_check.json");
            let content = EditPolicy {
                worktree: workdir.to_path_buf(),
                checks: self.edit_checks.clone(),
            };
            std::fs::write(&policy, content.to_json().to_string()).map_err(AdapterError::Spawn)?;
            // The check after each edit (s1427). Both fail open.
            let check = |sub: &str| {
                hook(
                    "Edit|Write|MultiEdit",
                    format!("{mason} hook {sub} --policy {}", quote(&policy)),
                )
            };
            if let Some(pre) = settings["hooks"]["PreToolUse"].as_array_mut() {
                pre.push(check("edit-snapshot"));
            }
            settings["hooks"]["PostToolUse"] = json!([check("edit-check")]);
        }
        let path = mcp_path.with_file_name("settings.json");
        std::fs::write(&path, settings.to_string()).map_err(AdapterError::Spawn)?;
        Ok(path)
    }

    fn launch(
        &self,
        cmd: AgentCommand,
        spec: &SessionSpec,
    ) -> Result<Box<dyn SessionHandle>, AdapterError> {
        let cmd = crate::sandbox::apply(cmd, self.sandbox.as_ref())?;
        launch_process(self.host.as_ref(), cmd, spec, Dialect::Claude)
    }
}

/// The kinds that run in a worktree a develop agent wrote and only read it.
pub fn reads_user_settings_only(step: StepKind) -> bool {
    matches!(
        step,
        StepKind::Explore
            | StepKind::Review
            | StepKind::Refine
            | StepKind::Diagnose
            | StepKind::Validate
            | StepKind::Triage
            | StepKind::TrustReview
            | StepKind::Critique
            | StepKind::Judge
            | StepKind::Challenge
            | StepKind::Errand
    )
}

impl AgentAdapter for ClaudeAdapter {
    fn name(&self) -> &'static str {
        "claude-code"
    }

    fn reads_instructions_for(&self, step: StepKind) -> Vec<String> {
        if reads_user_settings_only(step) {
            vec![]
        } else {
            self.capabilities().reads_instructions
        }
    }

    fn capabilities(&self) -> AgentCaps {
        AgentCaps {
            resume: true,
            mcp: true,
            effort_levels: EFFORT_LEVELS.map(String::from).to_vec(),
            usage_reports: true,
            plan_reports: true,
            text_deltas: true,
            reads_instructions: vec!["CLAUDE.md".into()],
            skills: true,
            guard_hook: true,
            read_only_mode: true,
            model_on_resume: true,
            models: vec!["opus".into(), "sonnet".into(), "haiku".into()],
            model_facts: claude_model_facts(),
            ..Default::default()
        }
    }

    fn usage_model(&self, billing: BillingKind) -> UsageModel {
        match billing {
            BillingKind::Subscription => UsageModel {
                windows: ["five_hour", "seven_day", "seven_day_opus"]
                    .map(|id| {
                        let (label, len) = claude_window_spec(id);
                        WindowSpec::new(id, &label, len)
                    })
                    .to_vec(),
                utilization: true,
                overage: true,
                spend: false,
            },
            BillingKind::Api => UsageModel {
                windows: vec![],
                utilization: false,
                overage: false,
                spend: true,
            },
        }
    }

    fn start(&self, spec: SessionSpec) -> Result<Box<dyn SessionHandle>, AdapterError> {
        let cmd = self.build_command(&spec, None)?;
        let note = self.foreign_note(&spec);
        Ok(mason_adapter_api::Warned::wrap(
            self.launch(cmd, &spec)?,
            note,
        ))
    }

    fn resume(
        &self,
        id: &str,
        note: String,
        spec: SessionSpec,
    ) -> Result<Box<dyn SessionHandle>, AdapterError> {
        let cmd = self.build_command(&spec, Some((id, &note)))?;
        let warn = self.foreign_note(&spec);
        Ok(mason_adapter_api::Warned::wrap(
            self.launch(cmd, &spec)?,
            warn,
        ))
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
            .map(|id| crate::hosted::reattach_as(h, id, &spec, Dialect::Claude)))
    }
}

/// Start the CLI described by `cmd`, directly or under a step host, and follow
/// its output as `dialect`.
/// A `SessionSpec::env` entry naming a file the raw stdout lines are appended to. A
/// recording aid: the CLI under test never sees the entry's meaning, only the variable.
pub const RECORD_STREAM_ENV: &str = "MASON_RECORD_STREAM";

pub(crate) fn launch_process(
    host: Option<&crate::hosted::HostLaunch>,
    cmd: AgentCommand,
    spec: &SessionSpec,
    dialect: Dialect,
) -> Result<Box<dyn SessionHandle>, AdapterError> {
    // Where the Codex CLI keeps its session files, from the step's own environment.
    let codex_home = crate::codex::home_from(&cmd.env);
    if let Some(h) = host {
        let key = spec
            .run_key
            .as_deref()
            .ok_or_else(|| AdapterError::Other("a hosted launch needs spec.run_key".into()))?;
        let id = crate::hosted::spawn(
            h,
            key,
            &cmd.program,
            &cmd.args,
            &cmd.env,
            &cmd.cwd,
            &cmd.stdin,
        )?;
        return Ok(crate::hosted::attach_as(h, id, spec, dialect));
    }
    let mut c = Command::new(&cmd.program);
    c.args(&cmd.args)
        .current_dir(&cmd.cwd)
        .env_clear()
        .envs(cmd.env.iter().map(|(k, v)| (k, v)))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = spawn_group(&mut c).map_err(AdapterError::Spawn)?;
    let pid = child.id();
    if let Some(mut sin) = child.stdin.take() {
        let _ = sin.write_all(cmd.stdin.as_bytes());
    }
    let stdout = child.stdout.take().expect("piped stdout");
    let mut stderr = child.stderr.take().expect("piped stderr");
    let tail = Arc::new(Mutex::new(String::new()));
    // The first host refusal anywhere on stderr (the tail below keeps only the last 2000 chars).
    let stderr_refusal: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let stderr_done = Arc::new(AtomicBool::new(false));
    {
        let tail = tail.clone();
        let (stderr_refusal, stderr_done) = (stderr_refusal.clone(), stderr_done.clone());
        thread::spawn(move || {
            let mut s = String::new();
            let _ = stderr.read_to_string(&mut s);
            if dialect == Dialect::Codex {
                *stderr_refusal.lock().unwrap_or_else(|e| e.into_inner()) =
                    crate::codex::host_refusal_in(&s);
            }
            let keep: String = s
                .chars()
                .rev()
                .take(2000)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect();
            *tail.lock().unwrap_or_else(|e| e.into_inner()) = keep;
            stderr_done.store(true, Ordering::SeqCst);
        });
    }
    let (tx, rx) = channel();
    let session_id = Arc::new(Mutex::new(None));
    let cancelled = Arc::new(AtomicBool::new(false));
    let timed_out = Arc::new(AtomicBool::new(false));
    let done = Arc::new(AtomicBool::new(false));

    // Deadline watchdog: kill the whole process group when time is up.
    if let Some(d) = spec.deadline {
        let (timed_out, done) = (timed_out.clone(), done.clone());
        let extra = spec.deadline_extra.clone();
        thread::spawn(move || {
            let end = Instant::now() + d;
            while Instant::now() < end + extra.get() {
                if done.load(Ordering::SeqCst) {
                    return;
                }
                thread::sleep(Duration::from_millis(20));
            }
            timed_out.store(true, Ordering::SeqCst);
            let _ = signal_group(pid, Signal::Kill);
        });
    }

    let accepted = spec.accepted.clone();
    let on_tokens = spec.on_tokens.clone();
    // `mason provider test --record` asks for every raw stdout line to be kept (task 1633).
    let mut tee = spec
        .env
        .iter()
        .find(|(k, _)| k == RECORD_STREAM_ENV)
        .and_then(|(_, p)| {
            std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(p)
                .ok()
        });
    {
        let (sid, cancelled, timed_out, done) = (
            session_id.clone(),
            cancelled.clone(),
            timed_out.clone(),
            done.clone(),
        );
        let (stderr_refusal, stderr_done) = (stderr_refusal.clone(), stderr_done.clone());
        thread::spawn(move || {
            let mut st = ParseState::new(dialect);
            st.codex_home = codex_home;
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if let Some(f) = tee.as_mut() {
                    let _ = writeln!(f, "{line}");
                }
                let evs = parse_line(&line, &mut st);
                if let (Some(f), Some(t)) = (&on_tokens, st.take_live()) {
                    f("", &t);
                }
                for ev in evs {
                    if let Some(id) = &st.session_id {
                        *sid.lock().unwrap_or_else(|e| e.into_inner()) = Some(id.clone());
                    }
                    let _ = tx.send(ev);
                }
            }
            let status = child.wait();
            done.store(true, Ordering::SeqCst);
            let _ = signal_group(pid, Signal::Kill); // stragglers
                                                     // Let the stderr reader finish (the group is killed, so its pipe is closed), but
                                                     // never wait on it for long.
            std::thread::sleep(Duration::from_millis(20));
            let wait_end = Instant::now() + Duration::from_secs(2);
            while !stderr_done.load(Ordering::SeqCst) && Instant::now() < wait_end {
                std::thread::sleep(Duration::from_millis(10));
            }
            if st.refusal.is_none() {
                st.refusal = stderr_refusal
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone();
            }
            let detail = tail
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .trim()
                .to_string();
            let outcome = if timed_out.load(Ordering::SeqCst) {
                Outcome::Timeout
            } else if cancelled.load(Ordering::SeqCst) {
                Outcome::NoResult
            } else {
                final_outcome(
                    &st,
                    accepted.is_set(),
                    status.ok().and_then(|s| s.code()),
                    &detail,
                )
            };
            let _ = tx.send(AgentEvent::Finished(outcome));
        });
    }
    Ok(Box::new(ProcessSession {
        rx,
        session_id,
        cancelled,
        pid,
        finished: false,
    }))
}

struct ProcessSession {
    rx: Receiver<AgentEvent>,
    session_id: Arc<Mutex<Option<String>>>,
    cancelled: Arc<AtomicBool>,
    pid: u32,
    finished: bool,
}

impl SessionHandle for ProcessSession {
    fn session_id(&self) -> Option<String> {
        self.session_id
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn next_event(&mut self) -> Option<AgentEvent> {
        if self.finished {
            return None;
        }
        loop {
            match self.rx.recv_timeout(Duration::from_secs(3600)) {
                Ok(e) => {
                    if matches!(e, AgentEvent::Finished(_)) {
                        self.finished = true;
                    }
                    return Some(e);
                }
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => {
                    self.finished = true;
                    return Some(AgentEvent::Finished(Outcome::Crash {
                        detail: "event stream lost".into(),
                    }));
                }
            }
        }
    }

    fn canceller(&self) -> Canceller {
        let (c, pid) = (self.cancelled.clone(), self.pid);
        Arc::new(move || {
            c.store(true, Ordering::SeqCst);
            let _ = signal_group(pid, Signal::Kill);
        })
    }
}

/// Which CLI's output a stream is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Dialect {
    #[default]
    Claude,
    Codex,
    Antigravity,
    Opencode,
    Copilot,
}

/// What the parser has learned so far from one invocation's stream.
#[derive(Default, Debug)]
pub struct ParseState {
    pub dialect: Dialect,
    pub session_id: Option<String>,
    pub result: Option<ResultInfo>,
    /// The latest usage snapshot the stream gave, for classifying a failed result.
    pub usage: Option<UsageSnapshot>,
    /// A refusal of the host's making seen on stderr or in command output (Codex only).
    pub refusal: Option<String>,
    /// The `terminal_reason` of the result event (`api_error`, ...), when the CLI gave one.
    pub terminal_reason: Option<String>,
    /// `CODEX_HOME` of the step's environment (Codex only); none: the process's, else `~/.codex`.
    pub codex_home: Option<PathBuf>,
    /// From the stream's own `apiKeySource`: a key means pay-per-token.
    pub billing: BillingKind,
    /// Figures of the messages this invocation has finished.
    closed: Tally,
    /// The message in progress: `message_start`, replaced by its `message_delta`.
    open: Option<Tally>,
    /// The invocation's cumulative figures when they last changed, taken by
    /// whoever reports them live ([`ParseState::take_live`]).
    live: Option<TokenReport>,
    last_live: Option<TokenReport>,
    context: ContextTrack,
    /// Assistant messages seen so far, for the turn of a file edit.
    pub(crate) turns: u32,
    /// The id of the message whose cache figures were last sent: one message is streamed as
    /// several lines that repeat its usage.
    last_cache_msg: Option<String>,
    /// The `Edit` and `Write` calls not yet answered, by `tool_use` id: what a denial refused.
    writes: std::collections::BTreeMap<String, (String, Value)>,
    /// Every call not yet answered, by `tool_use` id: its tool and, for `Bash`, the command
    /// line, so a failed result can say what failed (task 2273).
    calls: std::collections::BTreeMap<String, (String, Option<String>)>,
}

/// The text of a tool result: a string, or the text blocks of a list.
fn result_text(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(a) => a
            .iter()
            .filter_map(|b| b["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// A failed call's [`AgentEvent::ToolError`] (task 2273). File writes are left out: their
/// refusals are [`AgentEvent::Denied`], and a failed edit (the text to replace was not found)
/// is the agent's own work.
fn failed_call(
    block: &Value,
    calls: &mut std::collections::BTreeMap<String, (String, Option<String>)>,
) -> Option<AgentEvent> {
    let (tool, cmd) = calls.remove(block["tool_use_id"].as_str()?)?;
    if block["is_error"].as_bool() != Some(true)
        || matches!(
            tool.as_str(),
            "Edit" | "Write" | "MultiEdit" | "NotebookEdit"
        )
    {
        return None;
    }
    Some(crate::tool_error::event(
        &tool,
        cmd.as_deref(),
        None,
        &result_text(&block["content"]),
    ))
}

/// Whether a tool result's text says the harness's permission mode refused the call. Written
/// from the shapes Claude Code is known to use ("Permission to use Edit has been denied",
/// "... requires approval", don't-ask mode); not checked against every CLI version.
pub fn is_permission_denial(text: &str) -> bool {
    let t = text.to_lowercase();
    let perm = t.contains("permission") || t.contains("don't ask") || t.contains("dontask");
    let no = t.contains("denied")
        || t.contains("not allowed")
        || t.contains("haven't granted")
        || t.contains("has not been granted")
        || t.contains("requires approval")
        || t.contains("was blocked");
    perm && no
}

/// What a main-conversation message read from the prompt cache and wrote to it, once per
/// message. The write is split by lifetime when the usage's `cache_creation` object says.
fn cache_turn(message: &Value, last: &mut Option<String>) -> Option<AgentEvent> {
    let u = &message["usage"];
    let read = num(u, "cache_read_input_tokens").unwrap_or(0);
    let wrote = num(u, "cache_creation_input_tokens").unwrap_or(0);
    if read == 0 && wrote == 0 {
        return None;
    }
    if let Some(id) = message["id"].as_str() {
        if last.as_deref() == Some(id) {
            return None;
        }
        *last = Some(id.to_string());
    }
    let by = &u["cache_creation"];
    let write_5m = num(by, "ephemeral_5m_input_tokens").unwrap_or(0);
    let write_1h = num(by, "ephemeral_1h_input_tokens").unwrap_or(0);
    Some(AgentEvent::CacheTurn {
        read,
        write_5m,
        write_1h,
        write_other: wrote.saturating_sub(write_5m + write_1h),
    })
}

/// What is known of the context window's fill.
#[derive(Default, Debug)]
struct ContextTrack {
    /// The main conversation's model, from `system/init`.
    model: String,
    /// The window the stream stated (`system/init` or a `result`).
    reported: Option<u64>,
    /// The input of the latest message; `None` before one, and after a compaction.
    used: Option<u64>,
    /// The `(used, window)` last sent.
    sent: Option<(u64, u64)>,
}

impl ContextTrack {
    fn window(&self, used: u64) -> u64 {
        if let Some(w) = self.reported {
            return w;
        }
        let w = known_window(&self.model);
        // More in use than the assumed window holds: it is the large one.
        if used > w {
            LARGE_WINDOW
        } else {
            w
        }
    }

    /// The event for the figures as they stand, if they moved by a percentage point
    /// or the window changed since the last one sent.
    fn event(&mut self) -> Option<AgentEvent> {
        let used = self.used?;
        let window = self.window(used);
        let moved = self.sent.is_none_or(|(u, w)| {
            w != window || u128::from(u.abs_diff(used)) * 100 >= u128::from(window)
        });
        moved.then(|| {
            self.sent = Some((used, window));
            AgentEvent::Context { used, window }
        })
    }

    /// A message of the main conversation said what its input was.
    fn message(&mut self, usage: &Value) -> Option<AgentEvent> {
        let used: u64 = [
            "input_tokens",
            "cache_read_input_tokens",
            "cache_creation_input_tokens",
        ]
        .iter()
        .filter_map(|k| num(usage, k))
        .sum();
        if used == 0 {
            return None;
        }
        self.used = Some(used);
        self.event()
    }

    /// A `result` line's `modelUsage.<model>.contextWindow`: the main model's entry, or
    /// else the one that read the most.
    fn result(&mut self, model_usage: &Value) -> Option<AgentEvent> {
        let entries = model_usage.as_object()?;
        let read = |v: &Value| {
            [
                "inputTokens",
                "cacheReadInputTokens",
                "cacheCreationInputTokens",
            ]
            .iter()
            .filter_map(|k| num(v, k))
            .sum::<u64>()
        };
        let main = entries
            .iter()
            .find(|(k, _)| !self.model.is_empty() && k.starts_with(&self.model))
            .or_else(|| entries.iter().max_by_key(|(_, v)| read(v)))?;
        self.reported = Some(num(main.1, "contextWindow").filter(|w| *w > 0)?);
        self.event()
    }
}

const SMALL_WINDOW: u64 = 200_000;
const LARGE_WINDOW: u64 = 1_000_000;

/// The window assumed for a model until the stream states it. Only Haiku 5.5's was seen
/// in a capture; a `[1m]` name asks for the large one; the rest get the small one.
fn known_window(model: &str) -> u64 {
    if model.contains("[1m]") || model.starts_with("claude-haiku-5-5") {
        LARGE_WINDOW
    } else {
        SMALL_WINDOW
    }
}

/// A string cut to at most `FILE_EDIT_TEXT_MAX` bytes on a character boundary.
fn capped(s: &str, truncated: &mut bool) -> String {
    let max = mason_adapter_api::FILE_EDIT_TEXT_MAX;
    if s.len() <= max {
        return s.to_string();
    }
    *truncated = true;
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_string()
}

/// The file edits a `tool_use` block makes: one per `Edit`, one per entry of a `MultiEdit`,
/// one per `Write`. Any other tool makes none.
fn file_edits(name: &str, input: &Value, turn: u32) -> Vec<AgentEvent> {
    let Some(path) = input["file_path"].as_str() else {
        return vec![];
    };
    let one = |old: Option<&str>, new: &str| {
        let mut truncated = false;
        let old = old.map(|o| capped(o, &mut truncated));
        let new = capped(new, &mut truncated);
        AgentEvent::FileEdit {
            tool: name.to_string(),
            path: path.to_string(),
            old,
            new,
            truncated,
            turn,
        }
    };
    match name {
        "Edit" => vec![one(
            Some(input["old_string"].as_str().unwrap_or("")),
            input["new_string"].as_str().unwrap_or(""),
        )],
        "MultiEdit" => input["edits"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|e| {
                one(
                    Some(e["old_string"].as_str().unwrap_or("")),
                    e["new_string"].as_str().unwrap_or(""),
                )
            })
            .collect(),
        "Write" => vec![one(None, input["content"].as_str().unwrap_or(""))],
        _ => vec![],
    }
}

/// input, output, cache read, cache write.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Tally([u64; 4]);

impl Tally {
    fn of(u: &Value) -> Tally {
        Tally([
            num(u, "input_tokens").unwrap_or(0),
            num(u, "output_tokens").unwrap_or(0),
            num(u, "cache_read_input_tokens").unwrap_or(0),
            num(u, "cache_creation_input_tokens").unwrap_or(0),
        ])
    }
    /// `self` with the figures `u` states replacing the ones it had.
    fn replaced_by(self, u: &Value) -> Tally {
        let mut t = self;
        for (i, k) in [
            "input_tokens",
            "output_tokens",
            "cache_read_input_tokens",
            "cache_creation_input_tokens",
        ]
        .iter()
        .enumerate()
        {
            if let Some(n) = num(u, k) {
                t.0[i] = n;
            }
        }
        t
    }
    fn plus(self, o: Tally) -> Tally {
        let mut t = self;
        for i in 0..4 {
            t.0[i] += o.0[i];
        }
        t
    }
}

impl ParseState {
    fn publish(&mut self, cost_usd: Option<f64>) {
        let t = self.closed.plus(self.open.unwrap_or_default());
        let r = TokenReport {
            input: Some(t.0[0]),
            output: Some(t.0[1]),
            cache_read: Some(t.0[2]),
            cache_create: Some(t.0[3]),
            // As reported: the daemon offers it only for an api account (decision 0043).
            cost_usd,
        };
        if self.last_live.as_ref() != Some(&r) {
            self.last_live = Some(r.clone());
            self.live = Some(r);
        }
    }

    /// The cumulative figures if they changed since the last call.
    pub fn take_live(&mut self) -> Option<TokenReport> {
        self.live.take()
    }

    /// Codex: a finished turn's figures are added to the invocation's.
    pub(crate) fn add_turn(&mut self, r: &TokenReport) {
        self.closed = self.closed.plus(Tally([
            r.input.unwrap_or(0),
            r.output.unwrap_or(0),
            r.cache_read.unwrap_or(0),
            r.cache_create.unwrap_or(0),
        ]));
        self.publish(None);
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ResultInfo {
    pub is_error: bool,
    pub text: String,
    pub api_error_status: Option<u32>,
}

impl ParseState {
    pub fn new(dialect: Dialect) -> Self {
        ParseState {
            dialect,
            ..Default::default()
        }
    }
}

/// Input tokens not served from the cache, for streams whose input figure
/// includes the cached part (Codex, Antigravity). Without a cached figure the
/// input stays as reported.
pub(crate) fn input_without_cache(input: Option<u64>, cached: Option<u64>) -> Option<u64> {
    input.map(|i| i.saturating_sub(cached.unwrap_or(0)))
}

pub(crate) fn num(v: &Value, k: &str) -> Option<u64> {
    v.get(k).and_then(Value::as_u64)
}

pub(crate) fn clip(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        format!("{}…", s.chars().take(n).collect::<String>())
    }
}

/// The todo list of a `TodoWrite` call (`{"todos": [{content, status, activeForm}]}`).
/// None when the input is not that shape.
fn todo_items(input: &Value) -> Option<Vec<PlanItem>> {
    let list = input["todos"].as_array()?;
    Some(
        list.iter()
            .filter_map(|t| {
                let text = t["content"]
                    .as_str()
                    .or_else(|| t["activeForm"].as_str())?
                    .to_string();
                let status = match t["status"].as_str() {
                    Some("completed") => PlanStatus::Done,
                    Some("in_progress") => PlanStatus::Doing,
                    _ => PlanStatus::Pending,
                };
                Some(PlanItem { text, status })
            })
            .collect(),
    )
}

/// The skill a `Skill` call names (`{"skill": "mason:review"}`), on one line.
fn skill_name(input: &Value) -> Option<String> {
    let s = input["skill"].as_str()?.trim().trim_start_matches('/');
    let one: String = s.chars().filter(|c| !c.is_control()).collect();
    (!one.is_empty()).then(|| clip(&one, 100))
}

/// What a tool call is doing, in one line: "Editing src/lib.rs", "Running cargo test".
/// Not redacted here; the daemon redacts what it shows.
fn tool_summary(name: &str, input: &Value) -> String {
    let field = |k: &str| input[k].as_str().map(str::trim).filter(|s| !s.is_empty());
    let line = match name {
        "Edit" | "Write" | "MultiEdit" | "NotebookEdit" => {
            field("file_path").map(|p| format!("Editing {p}"))
        }
        "Bash" => field("command").map(|c| format!("Running {c}")),
        "Read" => field("file_path").map(|p| format!("Reading {p}")),
        "Grep" | "Glob" => field("pattern").map(|p| format!("Searching for {p}")),
        "TodoWrite" => Some("Updating the todo list".to_string()),
        "Skill" => skill_name(input).map(|s| format!("Using skill {s}")),
        "mcp__mason__run_check" => field("name").map(|n| format!("Running check {n}")),
        _ => None,
    };
    // Anything else is named, never dumped: its arguments may hold anything.
    let line = line.unwrap_or_else(|| format!("Using {}", name.trim_start_matches("mcp__mason__")));
    clip(&line.split_whitespace().collect::<Vec<_>>().join(" "), 200)
}

/// The windows Claude names, with their labels and lengths.
const CLAUDE_WINDOWS: &[(&str, &str, u64)] = &[
    ("five_hour", "5-hour", 5 * 3600),
    ("seven_day", "Weekly", 7 * 86400),
];

fn claude_window_spec(id: &str) -> (String, Option<u64>) {
    match id {
        "seven_day_opus" => ("Weekly (Opus)".into(), Some(7 * 86400)),
        _ => CLAUDE_WINDOWS
            .iter()
            .find(|(i, _, _)| *i == id)
            .map(|(_, l, n)| (l.to_string(), Some(*n)))
            // An id not known yet passes through, labelled with itself.
            .unwrap_or((id.to_string(), None)),
    }
}

fn window_state(status: Option<&str>) -> WindowState {
    match status {
        Some("allowed") | None => WindowState::Ok,
        Some("allowed_warning") => WindowState::Warning,
        // `rejected`, and anything we do not know: when unsure, blocked.
        Some(_) => WindowState::Blocked,
    }
}

fn claude_window(id: &str, status: Option<&str>, w: &Value) -> Window {
    let (label, length_secs) = claude_window_spec(id);
    Window {
        id: id.into(),
        label,
        length_secs,
        // Only what the stream reported, and only a fraction.
        utilization: w["utilization"]
            .as_f64()
            .filter(|u| (0.0..=1.0).contains(u)),
        resets_at: num(w, "resetsAt"),
        state: window_state(status.or_else(|| w["status"].as_str())),
    }
}

/// Read one `rate_limit_info` object: every window, the overage fields, and
/// from them whether new work is refused (ADR 0043).
pub fn usage_from_limit_info(i: &Value) -> UsageSnapshot {
    let top_status = i["status"].as_str();
    let top_type = i["rateLimitType"].as_str();
    let mut windows: Vec<Window> = i["unifiedWindows"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(id, w)| claude_window(id, None, w))
        .collect();
    // The window named at the top level, when `unifiedWindows` lacks it.
    if let Some(t) = top_type {
        if !windows.iter().any(|w| w.id == t) {
            windows.push(claude_window(t, top_status, i));
            if let Some(w) = windows.last_mut() {
                w.utilization = None;
            }
        }
    }
    let using = i["isUsingOverage"].as_bool();
    let o_status = i["overageStatus"].as_str();
    let o_reason = i["overageDisabledReason"].as_str();
    let state = match (using, o_status) {
        (Some(true), Some("rejected")) => OverageState::UsedUp,
        (Some(true), _) => OverageState::InUse,
        (_, Some("rejected")) => match o_reason {
            Some(r) => OverageState::Disabled(r.to_string()),
            None => OverageState::Off,
        },
        (None, None) if o_reason.is_none() => OverageState::NotOffered,
        (_, _) => OverageState::Off,
    };
    let overage = Overage {
        state,
        resets_at: num(i, "overageResetsAt"),
    };
    let blocked_windows: Vec<&Window> = windows
        .iter()
        .filter(|w| w.state == WindowState::Blocked)
        .collect();
    // It stays blocked until the last blocked window clears.
    let latest = blocked_windows
        .iter()
        .max_by_key(|w| w.resets_at.unwrap_or(0))
        .copied();
    let blocked = match (&overage.state, latest) {
        (OverageState::InUse, _) => None,
        (OverageState::UsedUp, Some(w)) => Some(Blocked {
            why: BlockedWhy::OverageUsedUp,
            until: overage.resets_at.or(w.resets_at),
        }),
        (_, Some(w)) => Some(Blocked {
            why: BlockedWhy::Window(w.id.clone()),
            until: w.resets_at,
        }),
        // Refused at the top level with no window to name.
        (_, None) if window_state(top_status) == WindowState::Blocked => Some(Blocked {
            why: BlockedWhy::Unreported(format!("status {}", top_status.unwrap_or("?"))),
            until: num(i, "resetsAt"),
        }),
        _ => None,
    };
    UsageSnapshot {
        windows,
        overage,
        blocked,
        ..Default::default()
    }
}

/// The session id the output of a `dialect` CLI names (a Codex thread id), read by that CLI's
/// own parser. `None` when the output is another CLI's, or names none. It stops at the first one.
pub fn session_id_in(dialect: Dialect, output: &str) -> Option<String> {
    let mut st = ParseState::new(dialect);
    output.lines().find_map(|line| {
        parse_line(line, &mut st);
        st.session_id.clone()
    })
}

/// Parse one `stream-json` line. Unknown or malformed lines yield nothing.
pub fn parse_line(line: &str, st: &mut ParseState) -> Vec<AgentEvent> {
    match st.dialect {
        Dialect::Codex => return crate::codex::parse_line(line, st),
        Dialect::Antigravity => return crate::antigravity::parse_line(line, st),
        Dialect::Opencode => return crate::opencode::parse_line(line, st),
        Dialect::Copilot => return crate::copilot::parse_line(line, st),
        Dialect::Claude => {}
    }
    let Ok(v) = serde_json::from_str::<Value>(line) else {
        return vec![];
    };
    let mut out = vec![];
    match (v["type"].as_str(), v["subtype"].as_str()) {
        (Some("system"), Some("init")) => {
            st.session_id = v["session_id"].as_str().map(String::from);
            if let Some(w) = num(&v, "contextWindow").filter(|w| *w > 0) {
                st.context.reported = Some(w);
            }
            if let Some(m) = v["model"].as_str().filter(|m| !m.is_empty()) {
                st.context.model = m.to_string();
                out.push(AgentEvent::Model(m.to_string()));
            }
            if v["apiKeySource"].as_str().is_some_and(|k| k != "none") {
                st.billing = BillingKind::Api;
            }
        }
        (Some("system"), Some("api_retry")) => out.push(AgentEvent::ApiRetry {
            attempt: num(&v, "attempt").unwrap_or(0) as u32,
            status: num(&v, "error_status").map(|n| n as u32),
            delay_ms: num(&v, "retry_delay_ms"),
        }),
        (Some("system"), Some(subtype)) if subtype.contains("compact") => {
            let meta = [&v["compact_metadata"], &v["compactMetadata"]];
            let figure = |keys: [&str; 2]| {
                meta.iter()
                    .find_map(|m| keys.iter().find_map(|k| num(m, k)))
            };
            let before = figure(["pre_tokens", "preTokens"]).or(st.context.used);
            let after = figure(["post_tokens", "postTokens"]);
            // The next message's fill is a new one, however close to the last.
            st.context.used = None;
            st.context.sent = None;
            out.push(AgentEvent::Compacted {
                subtype: subtype.to_string(),
                before,
                after,
            });
        }
        (Some("assistant"), _) => {
            // A subagent's messages fill its own window, not this session's.
            if v["parent_tool_use_id"].is_null() {
                out.extend(st.context.message(&v["message"]["usage"]));
                out.extend(cache_turn(&v["message"], &mut st.last_cache_msg));
            }
            st.turns += 1;
            for block in v["message"]["content"].as_array().into_iter().flatten() {
                match block["type"].as_str() {
                    Some("text") => {
                        if let Some(t) = block["text"].as_str() {
                            out.push(AgentEvent::Text(t.to_string()));
                        }
                    }
                    Some("tool_use") => {
                        let name = block["name"].as_str().unwrap_or("?").to_string();
                        let input = &block["input"];
                        if name == "Skill" {
                            if let Some(s) = skill_name(input) {
                                out.push(AgentEvent::Skill { name: s });
                            }
                        }
                        if name == "TodoWrite" {
                            if let Some(items) = todo_items(input) {
                                out.push(AgentEvent::Plan { items });
                            }
                        }
                        out.push(AgentEvent::ToolCall {
                            summary: tool_summary(&name, input),
                            name: name.clone(),
                        });
                        out.extend(file_edits(&name, input, st.turns));
                        if let Some(id) = block["id"].as_str() {
                            if st.calls.len() < 256 {
                                let cmd = input["command"].as_str().map(String::from);
                                st.calls.insert(id.to_string(), (name.clone(), cmd));
                            }
                        }
                        if let (true, Some(id)) = (
                            matches!(name.as_str(), "Edit" | "Write"),
                            block["id"].as_str(),
                        ) {
                            if st.writes.len() < 64 {
                                st.writes
                                    .insert(id.to_string(), (name.clone(), input.clone()));
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        (Some("user"), _) => {
            for block in v["message"]["content"].as_array().into_iter().flatten() {
                if block["type"].as_str() != Some("tool_result") {
                    continue;
                }
                out.extend(failed_call(block, &mut st.calls));
                let Some((tool, input)) = block["tool_use_id"]
                    .as_str()
                    .and_then(|id| st.writes.remove(id))
                else {
                    continue;
                };
                if block["is_error"].as_bool() != Some(true) {
                    continue;
                }
                let text = match &block["content"] {
                    Value::String(s) => s.clone(),
                    Value::Array(a) => a
                        .iter()
                        .filter_map(|b| b["text"].as_str())
                        .collect::<Vec<_>>()
                        .join("\n"),
                    _ => String::new(),
                };
                if !is_permission_denial(&text) {
                    continue;
                }
                let Some(path) = input["file_path"].as_str() else {
                    continue;
                };
                let (old, new) = if tool == "Edit" {
                    (
                        Some(input["old_string"].as_str().unwrap_or("").to_string()),
                        input["new_string"].as_str().unwrap_or("").to_string(),
                    )
                } else {
                    (None, input["content"].as_str().unwrap_or("").to_string())
                };
                out.push(AgentEvent::Denied {
                    tool,
                    path: path.to_string(),
                    old,
                    new,
                    detail: clip(text.trim(), 300),
                });
            }
        }
        (Some("stream_event"), _) => {
            let e = &v["event"];
            match e["type"].as_str() {
                Some("message_start") => {
                    let open = st.open.take().unwrap_or_default();
                    st.closed = st.closed.plus(open);
                    st.open = Some(Tally::of(&e["message"]["usage"]));
                    st.publish(None);
                    if v["parent_tool_use_id"].is_null() {
                        out.extend(st.context.message(&e["message"]["usage"]));
                    }
                }
                Some("content_block_delta") => {
                    // Only the main conversation's text; a subagent's is not the owner's chat.
                    if v["parent_tool_use_id"].is_null()
                        && e["delta"]["type"].as_str() == Some("text_delta")
                    {
                        if let Some(t) = e["delta"]["text"].as_str().filter(|t| !t.is_empty()) {
                            out.push(AgentEvent::TextDelta(t.to_string()));
                        }
                    }
                }
                Some("message_delta") => {
                    let cur = st.open.unwrap_or_default();
                    st.open = Some(cur.replaced_by(&e["usage"]));
                    st.publish(None);
                }
                _ => {}
            }
        }
        (Some("rate_limit_event"), _) => {
            let mut snap = usage_from_limit_info(&v["rate_limit_info"]);
            snap.session_id = v["session_id"]
                .as_str()
                .map(String::from)
                .or_else(|| st.session_id.clone());
            st.usage = Some(snap.clone());
            out.push(AgentEvent::Usage(snap));
        }
        (Some("result"), _) => {
            let u = &v["usage"];
            out.push(AgentEvent::Tokens(TokenReport {
                input: num(u, "input_tokens"),
                output: num(u, "output_tokens"),
                cache_read: num(u, "cache_read_input_tokens"),
                cache_create: num(u, "cache_creation_input_tokens"),
                cost_usd: v["total_cost_usd"].as_f64(),
            }));
            out.extend(st.context.result(&v["modelUsage"]));
            // The final figures replace the running tally.
            st.closed = Tally::of(u);
            st.open = None;
            st.publish(v["total_cost_usd"].as_f64());
            if st.session_id.is_none() {
                st.session_id = v["session_id"].as_str().map(String::from);
            }
            // Spend belongs to an api account; on a plan the figure is notional.
            let spend = (st.billing == BillingKind::Api)
                .then(|| v["total_cost_usd"].as_f64())
                .flatten();
            let refused = num(&v, "api_error_status") == Some(429);
            let mut snap = st.usage.clone().unwrap_or_default();
            let mut changed = false;
            if spend.is_some() {
                snap.spend_usd = spend;
                changed = true;
            }
            // A 429 no window explains is a rate limit that clears in minutes.
            if refused
                && snap.blocked.is_none()
                && !snap.windows.iter().any(|w| w.state == WindowState::Blocked)
            {
                snap.blocked = Some(Blocked {
                    why: BlockedWhy::RateLimit,
                    until: None,
                });
                changed = true;
            }
            if changed {
                snap.session_id = st.session_id.clone();
                st.usage = Some(snap.clone());
                out.push(AgentEvent::Usage(snap));
            }
            st.terminal_reason = v["terminal_reason"].as_str().map(String::from);
            st.result = Some(ResultInfo {
                is_error: v["is_error"].as_bool().unwrap_or(false),
                text: v["result"].as_str().unwrap_or_default().to_string(),
                api_error_status: num(&v, "api_error_status").map(|n| n as u32),
            });
        }
        _ => {}
    }
    out
}

/// The wording an agent CLI uses when it cannot authenticate, lowercased. The one
/// place these patterns live; each has a fixture in `fixtures/claude`.
pub const AUTH_FAILURE_WORDS: [&str; 5] = [
    "not logged in",
    "invalid api key",
    "please run /login",
    "authentication_error",
    "invalid x-api-key",
];

/// Does this say the CLI cannot authenticate? A 401 or 403 status, or the wording
/// in the result text (or on stderr when there is no result).
pub fn is_auth_failure(status: Option<u32>, text: &str) -> bool {
    if matches!(status, Some(401) | Some(403)) {
        return true;
    }
    let t = text.to_lowercase();
    AUTH_FAILURE_WORDS.iter().any(|w| t.contains(w))
}

/// Does this say the Console organization's prepaid credits are used up?
pub fn is_credits_exhausted(text: &str) -> bool {
    text.to_lowercase().contains("credit balance is too low")
}

/// The start of a crash detail that says the conversation outgrew the model's context window.
/// The daemon starts a fresh session with a brief on it; it is not a usage limit.
pub const CONTEXT_OVERFLOW: &str = "context overflow";

/// Does this say the prompt or conversation is too long for the model's context window?
pub fn is_context_overflow(text: &str) -> bool {
    let t = text.to_lowercase();
    [
        "prompt is too long",
        "context_length_exceeded",
        "exceeds the context window",
        "exceed context limit",
        "context window exceeded",
        "maximum context length",
        "conversation is too long",
        "input is too long",
    ]
    .iter()
    .any(|m| t.contains(m))
}

/// Does this say the API could not be reached or did not answer in time? Wording of the CLI's
/// own retry-exhausted results, which carry no status.
pub fn is_connection_trouble(text: &str) -> bool {
    let t = text.to_lowercase();
    t.contains("connection error")
        || t.contains("request timed out")
        || t.contains("socket hang up")
        || t.contains("fetch failed")
}

/// Name resolution or routing failures: the daemon waits for the network on those (#1257)
/// instead of holding the provider.
fn is_unreachable_network(lower: &str) -> bool {
    [
        "can't reach the api server",
        "unable to connect to api",
        "check your internet or dns",
        "enotfound",
        "eai_again",
        "enetunreach",
        "ehostunreach",
        "econnrefused",
        "etimedout",
    ]
    .iter()
    .any(|m| lower.contains(m))
}

/// Decide how an invocation ended, from its stream and exit.
pub fn decide(st: &ParseState, accepted: bool, exit_code: Option<i32>, stderr: &str) -> Outcome {
    final_outcome(st, accepted, exit_code, stderr)
}

/// See [`decide`].
pub fn final_outcome(
    st: &ParseState,
    accepted: bool,
    exit_code: Option<i32>,
    stderr: &str,
) -> Outcome {
    if let Some(line) = st.refusal.clone().or_else(|| {
        (st.dialect == Dialect::Codex)
            .then(|| crate::codex::host_refusal_in(stderr))
            .flatten()
    }) {
        return Outcome::HostRefusal {
            detail: format!(
                "{line}. Fix the host: the worktree path must have no symlink component"
            ),
        };
    }
    let Some(r) = &st.result else {
        let detail = match exit_code {
            Some(c) => format!(
                "the CLI exited with status {c} and no result; stderr: {}",
                clip(stderr, 500)
            ),
            None => format!(
                "the CLI was killed and gave no result; stderr: {}",
                clip(stderr, 500)
            ),
        };
        if is_credits_exhausted(stderr) {
            return Outcome::CreditsExhausted {
                detail: clip(stderr, 300),
            };
        }
        if is_auth_failure(None, stderr) {
            return Outcome::NotLoggedIn {
                detail: clip(stderr, 300),
            };
        }
        return Outcome::Crash { detail };
    };
    if !r.is_error {
        return if accepted {
            Outcome::Accepted
        } else {
            Outcome::NoResult
        };
    }
    let t = r.text.to_lowercase();
    if is_context_overflow(&r.text) {
        return Outcome::Crash {
            detail: format!("{CONTEXT_OVERFLOW}: {}", clip(&r.text, 300)),
        };
    }
    if is_credits_exhausted(&r.text) {
        return Outcome::CreditsExhausted {
            detail: clip(&r.text, 300),
        };
    }
    if is_auth_failure(r.api_error_status, &r.text) {
        return Outcome::NotLoggedIn {
            detail: clip(&r.text, 300),
        };
    }
    let limited = r.api_error_status == Some(429)
        || st.usage.as_ref().is_some_and(|u| {
            u.blocked.is_some() || u.windows.iter().any(|w| w.state == WindowState::Blocked)
        })
        || (t.contains("limit")
            && (t.contains("usage")
                || t.contains("hit your")
                || t.contains("limit reached")
                || t.contains("reached your")));
    if limited {
        let resets_at = r
            .text
            .split_once("resets")
            .map(|(_, rest)| rest.trim().to_string())
            .or_else(|| {
                let u = st.usage.as_ref()?;
                u.blocked
                    .as_ref()
                    .and_then(|b| b.until)
                    .or_else(|| {
                        u.windows
                            .iter()
                            .filter(|w| w.state == WindowState::Blocked)
                            .filter_map(|w| w.resets_at)
                            .max()
                    })
                    .map(|e| format!("epoch {e}"))
            });
        return Outcome::UsageLimit { resets_at };
    }
    let client_error = r
        .api_error_status
        .is_some_and(|s| (400..500).contains(&s) && s != 429);
    let down = r.api_error_status.is_some_and(|s| s >= 500)
        || (!client_error
            && ((st.terminal_reason.as_deref() == Some("api_error")
                && !is_unreachable_network(&t))
                || is_connection_trouble(&r.text)))
        || t.contains("overloaded")
        || t.contains("api error: 5")
        || t.contains("service unavailable");
    if down {
        return Outcome::ProviderDown {
            detail: clip(&r.text, 300),
        };
    }
    Outcome::Crash {
        detail: clip(&r.text, 300),
    }
}

/// What is known of each Claude alias, as of 2026-12-20. Source: Anthropic's public model
/// overview (docs.anthropic.com, "Models overview"); the aliases always name the newest model of
/// the family. No prices are listed: this table has no source for them.
const CLAUDE_FACTS: &[(&str, &str, u64)] = &[
    (
        "opus",
        "Most capable: deep reasoning and long, difficult work.",
        200_000,
    ),
    (
        "sonnet",
        "Balanced: strong coding at moderate speed.",
        200_000,
    ),
    (
        "haiku",
        "Fastest and lightest: quick, simple work.",
        200_000,
    ),
];

/// What a token read from the prompt cache costs on each model, in thousandths of an input
/// token's price (the published prices; a model not listed costs [`CACHE_READ_PERMILLE`]).
/// Named by the id a session reports, which may carry a date or a `[1m]` after it.
const CACHE_READ_PRICES: &[(&str, u64)] = &[
    ("claude-fable-5-1", 25),
    ("claude-fable-5-2", 25),
    ("claude-opus-5-5", 50),
    ("claude-opus-5-6", 50),
    ("claude-sonnet-5-5", 50),
    ("claude-sonnet-5-6", 50),
];

/// The read price of a model not in [`CACHE_READ_PRICES`]: a tenth of input.
pub const CACHE_READ_PERMILLE: u64 = 100;

/// The price of a cache read on `model`, in thousandths of an input token's price.
pub fn cache_read_permille(model: &str) -> u64 {
    CACHE_READ_PRICES
        .iter()
        .find(|(slug, _)| {
            model
                .strip_prefix(slug)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with(['-', '[']))
        })
        .map_or(CACHE_READ_PERMILLE, |(_, price)| *price)
}

fn claude_model_facts() -> Vec<mason_adapter_api::ModelFact> {
    CLAUDE_FACTS
        .iter()
        .map(|(slug, d, w)| mason_adapter_api::ModelFact {
            slug: (*slug).into(),
            description: (*d).into(),
            context_window: Some(*w),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_claude_model_has_a_description() {
        use mason_adapter_api::AgentAdapter;
        let caps =
            super::ClaudeAdapter::new("claude", "mason-mcp", std::env::temp_dir()).capabilities();
        assert!(!caps.models.is_empty());
        for m in &caps.models {
            let f = caps
                .model_facts
                .iter()
                .find(|f| &f.slug == m)
                .unwrap_or_else(|| panic!("no facts for {m}"));
            assert!(!f.description.trim().is_empty(), "{m} has no description");
            assert!(f.context_window.is_some_and(|w| w > 0));
        }
    }

    #[test]
    fn claude_models_are_strongest_first() {
        use mason_adapter_api::AgentAdapter;
        let a = super::ClaudeAdapter::new("claude", "mason-mcp", std::env::temp_dir());
        assert_eq!(a.capabilities().models, ["opus", "sonnet", "haiku"]);
    }

    #[test]
    fn a_message_reports_its_cache_write_by_lifetime_once() {
        let m = serde_json::json!({"id": "m1", "usage": {
            "cache_read_input_tokens": 1000, "cache_creation_input_tokens": 700,
            "cache_creation": {"ephemeral_5m_input_tokens": 100, "ephemeral_1h_input_tokens": 500}}});
        let mut last = None;
        assert_eq!(
            cache_turn(&m, &mut last),
            Some(AgentEvent::CacheTurn {
                read: 1000,
                write_5m: 100,
                write_1h: 500,
                write_other: 100
            })
        );
        // The same message streamed again is not counted twice.
        assert_eq!(cache_turn(&m, &mut last), None);
    }

    use super::*;
    use mason_adapter_api::StepKind;

    fn fixture(name: &str) -> String {
        std::fs::read_to_string(format!(
            "{}/fixtures/claude/{name}",
            env!("CARGO_MANIFEST_DIR")
        ))
        .unwrap()
    }

    fn parse(name: &str) -> (Vec<AgentEvent>, ParseState) {
        let mut st = ParseState::default();
        let ev = fixture(name)
            .lines()
            .flat_map(|l| parse_line(l, &mut st))
            .collect();
        (ev, st)
    }

    #[test]
    fn a_todo_write_call_gives_a_plan_and_tool_lines() {
        // Synthetic fixture (not a capture): see fixtures/claude/README.md.
        let (ev, _) = parse("synthetic_todo_write.jsonl");
        let items = ev
            .iter()
            .find_map(|e| match e {
                AgentEvent::Plan { items } => Some(items.clone()),
                _ => None,
            })
            .expect("a Plan event");
        let count = |s: PlanStatus| items.iter().filter(|i| i.status == s).count();
        assert_eq!(items.len(), 7);
        assert_eq!(
            (
                count(PlanStatus::Done),
                count(PlanStatus::Doing),
                count(PlanStatus::Pending)
            ),
            (3, 1, 3)
        );
        assert_eq!(
            items
                .iter()
                .find(|i| i.status == PlanStatus::Doing)
                .unwrap()
                .text,
            "Count tool calls"
        );
        let summaries: Vec<&str> = ev
            .iter()
            .filter_map(|e| match e {
                AgentEvent::ToolCall { summary, .. } => Some(summary.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(
            summaries,
            [
                "Updating the todo list",
                "Editing crates/daemon/src/views.rs",
                "Running cargo test"
            ]
        );
    }

    fn contexts(ev: &[AgentEvent]) -> Vec<(u64, u64)> {
        ev.iter()
            .filter_map(|e| match e {
                AgentEvent::Context { used, window } => Some((*used, *window)),
                _ => None,
            })
            .collect()
    }

    /// The peak percent and compaction count a step would record from these events,
    /// printed for the s1108 exit test.
    fn fill(name: &str, ev: &[AgentEvent]) -> (u64, u32) {
        let mut c = crate::runner::ContextStats::default();
        ev.iter().for_each(|e| c.observe(e));
        let peak = c.peak_used * 100 / c.window;
        println!("{name}: peak {peak}% compactions {}", c.compactions);
        (peak, c.compactions)
    }

    #[test]
    fn context_fill_of_the_captured_runs() {
        let (ev, _) = parse("real_tool_suspend.jsonl");
        // The second message moved less than a point, so it sends nothing.
        assert_eq!(contexts(&ev), [(34_300, 1_000_000)]);
        assert_eq!(fill("real_tool_suspend.jsonl", &ev), (3, 0));
        let (ev, _) = parse("real_plain.jsonl");
        assert_eq!(contexts(&ev), [(35_278, 1_000_000)]);
        let (ev, _) = parse("real_partial_messages.jsonl");
        assert_eq!(contexts(&ev), [(7_505, 1_000_000)]);
    }

    #[test]
    fn context_fill_around_a_compaction() {
        // Synthetic fixture (not a capture): see fixtures/claude/README.md.
        let (ev, _) = parse("synthetic_compaction.jsonl");
        assert_eq!(
            contexts(&ev),
            [
                (100_000, 200_000),
                (170_000, 200_000),
                (184_000, 200_000),
                (30_000, 200_000)
            ]
        );
        let compacted: Vec<&AgentEvent> = ev
            .iter()
            .filter(|e| matches!(e, AgentEvent::Compacted { .. }))
            .collect();
        assert_eq!(
            compacted,
            [&AgentEvent::Compacted {
                subtype: "compact_boundary".into(),
                before: Some(185_000),
                after: None,
            }]
        );
        assert_eq!(fill("synthetic_compaction.jsonl", &ev), (92, 1));
    }

    #[test]
    fn context_window_is_corrected_by_the_result_and_other_system_lines_pass() {
        let mut st = ParseState::default();
        let mut feed = |l: &str| parse_line(l, &mut st);
        feed(r#"{"type":"system","subtype":"init","model":"claude-new-9"}"#);
        let ev = feed(
            r#"{"type":"stream_event","event":{"type":"message_start","message":{"usage":{"input_tokens":50000}}}}"#,
        );
        assert_eq!(contexts(&ev), [(50_000, 200_000)]);
        assert!(feed(r#"{"type":"system","subtype":"thinking_tokens"}"#).is_empty());
        let ev = feed(
            r#"{"type":"result","is_error":false,"usage":{},"modelUsage":{"claude-new-9[1m]":{"contextWindow":1000000}}}"#,
        );
        assert_eq!(contexts(&ev), [(50_000, 1_000_000)]);
        // A later CLI's name for it is still seen, with the last fill as what was there.
        let ev = feed(r#"{"type":"system","subtype":"auto_compaction"}"#);
        assert_eq!(
            ev,
            [AgentEvent::Compacted {
                subtype: "auto_compaction".into(),
                before: Some(50_000),
                after: None,
            }]
        );
    }

    #[test]
    fn todowrite_is_offered_to_every_step() {
        let a = ClaudeAdapter::new("claude", "mason-mcp", std::env::temp_dir());
        for kind in [StepKind::Explore, StepKind::Develop, StepKind::Review] {
            let c = a.build_command(&spec(kind), None).unwrap();
            let i = c.args.iter().position(|x| x == "--tools").unwrap();
            assert!(c.args[i + 1].split(',').any(|t| t == "TodoWrite"));
            let j = c.args.iter().position(|x| x == "--allowedTools").unwrap();
            assert!(c.args[j + 1..].iter().any(|t| t == "TodoWrite"));
        }
    }

    #[test]
    fn real_plain_run_parses() {
        let (ev, st) = parse("real_plain.jsonl");
        assert!(st.session_id.is_some());
        assert!(
            ev.iter()
                .any(|e| matches!(e, AgentEvent::Text(t) if t == "pong")),
            "{ev:?}"
        );
        let tokens = ev
            .iter()
            .find_map(|e| {
                if let AgentEvent::Tokens(t) = e {
                    Some(t)
                } else {
                    None
                }
            })
            .unwrap();
        assert!(
            tokens.output.is_some() && tokens.cache_read.is_some() && tokens.cost_usd.is_some()
        );
        assert_eq!(
            final_outcome(&st, false, Some(0), ""),
            Outcome::NoResult,
            "no submission"
        );
        assert_eq!(final_outcome(&st, true, Some(0), ""), Outcome::Accepted);
    }

    #[test]
    fn partial_messages_give_live_figures_that_end_at_the_result() {
        let mut st = ParseState::default();
        let mut lives = vec![];
        let mut result = None;
        for l in fixture("real_partial_messages.jsonl").lines() {
            for e in parse_line(l, &mut st) {
                if let AgentEvent::Tokens(t) = e {
                    result = Some(t);
                }
            }
            if let Some(t) = st.take_live() {
                lives.push(t);
            }
        }
        let result = result.unwrap();
        let last = lives.last().unwrap();
        assert_eq!(
            (last.input, last.output, last.cache_read, last.cache_create),
            (
                result.input,
                result.output,
                result.cache_read,
                result.cache_create
            )
        );
        assert_eq!(result.output, Some(988));
        // After message 1 is over (its delta) the figure is that message's, not 16.
        assert!(lives.iter().any(|t| t.output == Some(137)), "{lives:?}");
        // After message 2's delta: 137 + 851, exactly the result's output.
        assert!(lives.iter().any(|t| t.output == Some(988)));
        // Never goes down.
        assert!(lives.windows(2).all(|w| w[1].output >= w[0].output));
    }

    #[test]
    fn a_repeated_assistant_event_does_not_change_the_tally() {
        let mut st = ParseState::default();
        let lines: Vec<String> = fixture("real_partial_messages.jsonl")
            .lines()
            .map(String::from)
            .collect();
        let before_assistant = lines
            .iter()
            .position(|l| l.contains("\"type\":\"assistant\""))
            .unwrap();
        for l in &lines[..before_assistant] {
            parse_line(l, &mut st);
        }
        st.take_live();
        for l in lines
            .iter()
            .filter(|l| l.contains("\"type\":\"assistant\""))
        {
            parse_line(l, &mut st);
            parse_line(l, &mut st);
        }
        assert_eq!(st.take_live(), None, "assistant events carry no figure");
    }

    #[test]
    fn a_plain_stream_has_a_live_figure_only_at_the_result() {
        let mut st = ParseState::default();
        let mut n = 0;
        for l in fixture("real_plain.jsonl").lines() {
            parse_line(l, &mut st);
            if st.take_live().is_some() {
                n += 1;
            }
        }
        assert_eq!(n, 1);
    }

    #[test]
    fn real_tool_run_reports_tool_calls_and_honest_rate_limits() {
        let (ev, _) = parse("real_tool_suspend.jsonl");
        assert!(ev.iter().any(
            |e| matches!(e, AgentEvent::ToolCall { name, .. } if name == "mcp__spike__run_check")
        ));
        let u = ev
            .iter()
            .find_map(|e| {
                if let AgentEvent::Usage(u) = e {
                    Some(u)
                } else {
                    None
                }
            })
            .unwrap();
        let w = u.window("five_hour").unwrap();
        assert_eq!(w.state, WindowState::Ok, "status allowed");
        assert_eq!(w.id, "five_hour", "the window named in the event");
        assert!(w.resets_at.is_some());
        assert!(
            u.windows.iter().any(|x| x.id == "seven_day"),
            "all windows kept"
        );
        assert!(
            w.utilization.is_some(),
            "reported by the stream, so passed on"
        );
    }

    #[test]
    fn synthetic_usage_limit_is_a_hold_with_a_reset_time() {
        let (ev, st) = parse("synthetic_usage_limit.jsonl");
        assert!(
            matches!(ev.iter().find(|e| matches!(e, AgentEvent::Usage(_))), Some(AgentEvent::Usage(u)) if u.window("five_hour").is_some_and(|w| w.state == WindowState::Blocked) && u.windows[0].utilization.is_none())
        );
        assert_eq!(
            final_outcome(&st, false, Some(1), ""),
            Outcome::UsageLimit {
                resets_at: Some("3pm".into())
            }
        );
    }

    #[test]
    fn synthetic_outage_reports_retries_then_provider_down() {
        let (ev, st) = parse("synthetic_provider_down.jsonl");
        let retries: Vec<_> = ev
            .iter()
            .filter(|e| matches!(e, AgentEvent::ApiRetry { .. }))
            .collect();
        assert_eq!(retries.len(), 2);
        assert!(matches!(
            final_outcome(&st, false, Some(1), ""),
            Outcome::ProviderDown { .. }
        ));
    }

    #[test]
    fn a_logged_out_cli_is_a_credentials_hold_not_a_crash() {
        // Was pinned as a crash (task #95): a crash fails the task, but an expired
        // login fails every task the same way and only the owner can fix it, so
        // it is a hold with the `credentials` alert.
        for f in [
            "synthetic_not_logged_in.jsonl",
            "synthetic_auth_401.jsonl",
            "synthetic_auth_403.jsonl",
            "synthetic_invalid_api_key.jsonl",
            "synthetic_authentication_error.jsonl",
        ] {
            let (_, st) = parse(f);
            match final_outcome(&st, false, Some(1), "") {
                Outcome::NotLoggedIn { detail } => assert!(!detail.is_empty(), "{f}"),
                o => panic!("{f}: {o:?}"),
            }
        }
    }

    #[test]
    fn the_same_wording_on_stderr_with_no_result_is_not_logged_in() {
        let st = ParseState::default();
        for e in [
            "Error: Not logged in \u{b7} Please run /login",
            "Invalid API key",
            "authentication_error: bad token",
        ] {
            assert!(
                matches!(
                    final_outcome(&st, false, Some(1), e),
                    Outcome::NotLoggedIn { .. }
                ),
                "{e}"
            );
        }
    }

    #[test]
    fn a_used_up_credit_balance_is_its_own_outcome_not_a_crash() {
        let mut st = ParseState::default();
        parse_line(
            r#"{"type":"result","is_error":true,"api_error_status":400,"result":"Credit balance is too low"}"#,
            &mut st,
        );
        assert!(matches!(
            final_outcome(&st, false, Some(1), ""),
            Outcome::CreditsExhausted { .. }
        ));
        let st = ParseState::default();
        assert!(matches!(
            final_outcome(
                &st,
                false,
                Some(1),
                "Your credit balance is too low to access the Anthropic API"
            ),
            Outcome::CreditsExhausted { .. }
        ));
    }

    #[test]
    fn a_credits_account_uses_the_key_and_never_the_oauth_token() {
        let dir = std::env::temp_dir().join(format!("mason-credkey-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("c.env");
        std::fs::write(
            &file,
            "ANTHROPIC_API_KEY=sk-console\nCLAUDE_CODE_OAUTH_TOKEN=plan\n",
        )
        .unwrap();
        let mut a = adapter(&[("CLAUDE_CODE_OAUTH_TOKEN", "inherited")]);
        a.env_file = Some(file.clone());
        a.api_key_only = true;
        let spec = spec(StepKind::Develop);
        let c = a.build_command(&spec, None).unwrap();
        let get = |k: &str| {
            c.env
                .iter()
                .find(|(ek, _)| ek == k)
                .map(|(_, v)| v.as_str())
        };
        assert_eq!(get("ANTHROPIC_API_KEY"), Some("sk-console"));
        assert_eq!(get("CLAUDE_CODE_OAUTH_TOKEN"), None);
        // No key in the file: refused, never a fall back to the login.
        std::fs::write(&file, "CLAUDE_CODE_OAUTH_TOKEN=plan\n").unwrap();
        assert!(a.build_command(&spec, None).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn synthetic_connection_error_and_timeout_are_provider_down() {
        for f in [
            "synthetic_connection_error.jsonl",
            "synthetic_request_timed_out.jsonl",
        ] {
            let (_, st) = parse(f);
            assert!(
                matches!(
                    final_outcome(&st, false, Some(1), ""),
                    Outcome::ProviderDown { .. }
                ),
                "{f}"
            );
        }
    }

    #[test]
    fn a_client_error_is_not_a_provider_outage_even_with_api_error_reason() {
        let mut st = ParseState::default();
        parse_line(
            r#"{"type":"result","is_error":true,"api_error_status":404,"result":"model not found","terminal_reason":"api_error"}"#,
            &mut st,
        );
        assert!(matches!(
            final_outcome(&st, false, Some(1), ""),
            Outcome::Crash { .. }
        ));
    }

    #[test]
    fn synthetic_context_overflow_is_a_crash_not_a_usage_hold() {
        let (_, st) = parse("synthetic_context_overflow.jsonl");
        match final_outcome(&st, false, Some(1), "") {
            Outcome::Crash { detail } => assert!(detail.starts_with(CONTEXT_OVERFLOW), "{detail}"),
            o => panic!("{o:?}"),
        }
    }

    #[test]
    fn a_codex_model_name_never_reaches_the_claude_cli() {
        let a = adapter(&[]);
        for m in ["gpt-5-codex", "codex-mini", "o3"] {
            let mut sp = spec(StepKind::Develop);
            sp.model = Some(m.into());
            let c = a.build_command(&sp, None).unwrap();
            assert!(!c.args.iter().any(|x| x == "--model"), "{m}: {:?}", c.args);
            let note = a.foreign_note(&sp).unwrap();
            assert!(note.contains(m) && note.contains("codex"), "{note}");
        }
        let mut sp = spec(StepKind::Develop);
        sp.model = Some("opus".into());
        let c = a.build_command(&sp, None).unwrap();
        assert!(c.args.join(" ").contains("--model opus"));
        assert!(a.foreign_note(&sp).is_none());
    }

    #[test]
    fn a_plain_error_result_stays_a_crash() {
        let mut st = ParseState::default();
        parse_line(
            r#"{"type":"result","is_error":true,"api_error_status":400,"result":"bad request"}"#,
            &mut st,
        );
        assert!(matches!(
            final_outcome(&st, false, Some(1), ""),
            Outcome::Crash { .. }
        ));
    }

    #[test]
    fn no_result_event_is_a_crash_with_stderr() {
        let st = ParseState::default();
        match final_outcome(&st, false, Some(2), "boom: segfault") {
            Outcome::Crash { detail } => {
                assert!(detail.contains("status 2") && detail.contains("segfault"))
            }
            o => panic!("{o:?}"),
        }
    }

    #[test]
    fn garbage_lines_are_ignored() {
        let mut st = ParseState::default();
        for l in [
            "",
            "not json",
            "{",
            "[]",
            "{\"type\":42}",
            "{\"type\":\"mystery\"}",
        ] {
            assert!(parse_line(l, &mut st).is_empty(), "{l:?}");
        }
    }

    fn spec(step: StepKind) -> SessionSpec {
        let mut s = SessionSpec::new(step, "do the thing", "/work");
        s.env = vec![("EXTRA".into(), "1".into())];
        s
    }

    fn adapter(parent: &[(&str, &str)]) -> ClaudeAdapter {
        let mut a = ClaudeAdapter::new(
            "/bin/claude",
            "/bin/mason-mcp",
            std::env::temp_dir().join("mason-adapter-test"),
        );
        a.parent_env = Some(
            parent
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
        );
        a
    }

    #[test]
    fn environment_is_an_allowlist_with_hardening() {
        let parent = [
            ("PATH", "/usr/bin"),
            ("HOME", "/h"),
            ("LC_CTYPE", "en"),
            ("ANTHROPIC_API_KEY", "k"),
            ("GITHUB_TOKEN", "ghp_x"),
            ("GH_TOKEN", "x"),
            ("SSH_AUTH_SOCK", "/s"),
            ("AWS_SECRET_ACCESS_KEY", "x"),
            ("GIT_ASKPASS", "/real/askpass"),
            ("NPM_TOKEN", "x"),
            ("MCP_TOOL_TIMEOUT", "1"),
        ];
        let env = sanitized_env(
            &spec(StepKind::Develop),
            parent.map(|(k, v)| (k.to_string(), v.to_string())),
            None,
        );
        let get = |k: &str| env.iter().find(|(ek, _)| ek == k).map(|(_, v)| v.as_str());
        for dropped in [
            "GITHUB_TOKEN",
            "GH_TOKEN",
            "SSH_AUTH_SOCK",
            "AWS_SECRET_ACCESS_KEY",
            "NPM_TOKEN",
        ] {
            assert_eq!(get(dropped), None, "{dropped} must not reach the agent");
        }
        assert_eq!(get("ANTHROPIC_API_KEY"), Some("k"));
        assert_eq!(
            get("GIT_ASKPASS"),
            Some("/usr/bin/false"),
            "overridden, not inherited"
        );
        assert_eq!(get("GIT_ALLOW_PROTOCOL"), Some("file"));
        assert_eq!(get("GIT_TERMINAL_PROMPT"), Some("0"));
        assert_eq!(
            get("MCP_TOOL_TIMEOUT"),
            Some("600000"),
            "explicit, not inherited and not the default"
        );
        assert_eq!(get("CLAUDE_CODE_MCP_TOOL_IDLE_TIMEOUT"), Some("600000"));
        assert_eq!(get("EXTRA"), Some("1"));
        assert_eq!(get("MASON_STEP_KIND"), Some("develop"));
        assert_eq!(env.iter().filter(|(k, _)| k == "GIT_ASKPASS").count(), 1);

        // Windows: the system variables pass in any case, and only there.
        for name in ["SystemRoot", "SYSTEMROOT", "Path", "TEMP", "PATHEXT"] {
            assert!(passes(name, true), "{name}");
        }
        assert!(!passes("SystemRoot", false));
        assert!(!passes("Path", false));
        assert!(!passes("GITHUB_TOKEN", true));
    }

    #[test]
    fn the_env_file_is_parsed_without_a_shell() {
        let text = "# comment\n#export CLAUDE_CODE_OAUTH_TOKEN=old\n\n\
                    export CLAUDE_CODE_OAUTH_TOKEN=first\n\
                    CLAUDE_CODE_OAUTH_TOKEN='tok' # note\n\
                    ANTHROPIC_BASE_URL=\"http://127.0.0.1:1\"\n\
                    ANTHROPIC_API_KEY=\nPATH=/evil\nnot a line\n";
        let want = [
            ("CLAUDE_CODE_OAUTH_TOKEN", "tok"),
            ("ANTHROPIC_BASE_URL", "http://127.0.0.1:1"),
        ];
        assert_eq!(
            parse_env_file(text),
            want.map(|(k, v)| (k.to_string(), v.to_string()))
        );
    }

    #[test]
    fn the_env_file_is_read_for_every_session() {
        let mut a = adapter(&[
            ("PATH", "/usr/bin"),
            ("ANTHROPIC_API_KEY", "inherited"),
            ("CLAUDE_CODE_OAUTH_TOKEN", "inherited"),
        ]);
        let file = a
            .state_dir
            .with_file_name(format!("mason-claude-env-{}", std::process::id()));
        let _ = std::fs::remove_file(&file);
        a.env_file = Some(file.clone());
        let creds = |resume| {
            let c = a.build_command(&spec(StepKind::Develop), resume).unwrap();
            let get = |k: &str| c.env.iter().find(|(ek, _)| ek == k).map(|(_, v)| v.clone());
            (get("CLAUDE_CODE_OAUTH_TOKEN"), get("ANTHROPIC_API_KEY"))
        };
        let inherited = Some("inherited".to_string());
        assert_eq!(creds(None), (inherited.clone(), inherited), "no file");
        for (token, resume) in [("one", None), ("two", Some(("s1", "go on")))] {
            std::fs::write(&file, format!("export CLAUDE_CODE_OAUTH_TOKEN={token}\n")).unwrap();
            assert_eq!(creds(resume), (Some(token.to_string()), None));
        }
        std::fs::remove_file(&file).unwrap();
    }

    #[test]
    fn read_only_steps_get_read_only_tools_and_no_remote_git() {
        let a = adapter(&[
            ("PATH", "/usr/bin"),
            ("ANTHROPIC_BASE_URL", "http://127.0.0.1:1"),
        ]);
        let c = a.build_command(&spec(StepKind::Review), None).unwrap();
        let tools_at = c.args.iter().position(|x| x == "--tools").unwrap();
        assert_eq!(c.args[tools_at + 1], "Read,Grep,Glob,TodoWrite,Skill");
        let joined = c.args.join(" ");
        assert!(
            joined.contains("mcp__mason__submit_review")
                && !joined.contains("mcp__mason__submit_change")
        );
        assert!(!joined.contains("Edit") || joined.contains("--disallowedTools"));
        let dis = c
            .args
            .iter()
            .position(|x| x == "--disallowedTools")
            .unwrap();
        for banned in ["Bash(git push:*)", "Bash(git fetch:*)", "WebFetch"] {
            assert!(c.args[dis..].contains(&banned.to_string()), "{banned}");
        }
        let c = a.build_command(&spec(StepKind::Develop), None).unwrap();
        let tools_at = c.args.iter().position(|x| x == "--tools").unwrap();
        assert!(c.args[tools_at + 1].contains("Edit") && c.args[tools_at + 1].contains("Bash"));
        assert!(c.args.join(" ").contains("mcp__mason__run_check"));
    }

    #[test]
    fn an_owner_chats_access_maps_to_the_permission_mode() {
        use mason_adapter_api::Access;
        let a = adapter(&[("ANTHROPIC_BASE_URL", "http://127.0.0.1:1")]);
        let mode = |access: Option<Access>| {
            let mut sp = spec(StepKind::Chat);
            sp.access = access;
            let c = a.build_command(&sp, None).unwrap();
            let at = c
                .args
                .iter()
                .position(|x| x == "--permission-mode")
                .unwrap();
            c.args[at + 1].clone()
        };
        assert_eq!(mode(Some(Access::ReadOnly)), "plan");
        assert_eq!(mode(Some(Access::Write)), "dontAsk");
        assert_eq!(mode(None), "dontAsk");
        let caps = a.capabilities();
        assert!(caps.read_only_mode && caps.model_on_resume);
    }

    /// An owner's home and a worktree, each with its `CLAUDE.md`.
    fn home_and_worktree() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let root = tempfile::tempdir().unwrap();
        let (home, work) = (root.path().join("home"), root.path().join("w (1)"));
        std::fs::create_dir_all(home.join(".claude")).unwrap();
        std::fs::create_dir_all(&work).unwrap();
        std::fs::write(home.join(".claude/CLAUDE.md"), "OWNER RULE\n").unwrap();
        std::fs::write(work.join("CLAUDE.md"), "PROJECT RULE, see `@docs`\n").unwrap();
        (root, home, work)
    }

    fn at_home(home: &Path) -> ClaudeAdapter {
        adapter(&[
            ("ANTHROPIC_BASE_URL", "http://127.0.0.1:1"),
            ("HOME", &home.display().to_string()),
        ])
    }

    #[cfg(unix)]
    fn in_dir(step: StepKind, work: &Path) -> SessionSpec {
        let mut s = spec(step);
        s.workdir = work.to_path_buf();
        s
    }

    /// The appended system prompt, from the argument or the file the CLI is given.
    fn appended(c: &AgentCommand) -> String {
        let after = |flag: &str| {
            let at = c.args.iter().position(|x| x == flag)?;
            Some(c.args[at + 1].clone())
        };
        after("--append-system-prompt").unwrap_or_else(|| {
            std::fs::read_to_string(after("--append-system-prompt-file").unwrap()).unwrap()
        })
    }

    /// What the settings file excludes; nothing is excluded without the key.
    #[cfg(unix)]
    fn excluded(c: &AgentCommand) -> Vec<PathBuf> {
        settings_of(c)["claudeMdExcludes"]
            .as_array()
            .map(|a| a.iter().map(|v| v.as_str().unwrap().into()).collect())
            .unwrap_or_default()
    }

    #[cfg(unix)]
    #[test]
    fn read_only_sessions_load_user_settings_only() {
        let (_root, home, work) = home_and_worktree();
        let a = at_home(&home);
        let c = a
            .build_command(&in_dir(StepKind::Develop, &work), None)
            .unwrap();
        assert!(!c.args.iter().any(|x| x == "--setting-sources"));
        for step in [
            StepKind::Review,
            StepKind::Explore,
            StepKind::Refine,
            StepKind::Diagnose,
            StepKind::Validate,
            StepKind::Triage,
            StepKind::TrustReview,
            StepKind::Critique,
            StepKind::Judge,
            StepKind::Challenge,
        ] {
            let c = a.build_command(&in_dir(step, &work), None).unwrap();
            let at = c
                .args
                .iter()
                .position(|x| x == "--setting-sources")
                .unwrap();
            assert_eq!(c.args[at + 1], "user", "{step:?}");
            assert!(a.reads_instructions_for(step).is_empty());
            let p = appended(&c);
            assert!(
                p.contains("OWNER RULE") && !p.contains("PROJECT RULE"),
                "{step:?}"
            );
            assert_eq!(excluded(&c), [home.join(".claude/CLAUDE.md")], "{step:?}");
        }
        assert_eq!(
            a.reads_instructions_for(StepKind::Develop),
            vec!["CLAUDE.md".to_string()]
        );
    }

    #[cfg(unix)]
    #[test]
    fn sessions_in_different_worktrees_get_the_same_instructions_and_exclude_them() {
        let (root, home, work) = home_and_worktree();
        let other = root.path().join("other");
        std::fs::create_dir_all(&other).unwrap();
        std::fs::copy(work.join("CLAUDE.md"), other.join("CLAUDE.md")).unwrap();
        let a = at_home(&home);
        let build = |w: &Path| {
            a.build_command(&in_dir(StepKind::Develop, w), None)
                .unwrap()
        };
        let (one, two) = (build(&work), build(&other));
        let p = appended(&one);
        assert_eq!(p, appended(&two));
        let at = |s: &str| p.find(s).unwrap_or_else(|| panic!("{s}: {p}"));
        assert!(at("OWNER RULE") < at("PROJECT RULE"));
        let owner = home.join(".claude/CLAUDE.md");
        at(&owner.display().to_string());
        assert_eq!(excluded(&one), [owner.clone(), work.join("CLAUDE.md")]);
        assert_eq!(excluded(&two), [owner, other.join("CLAUDE.md")]);
    }

    #[cfg(unix)]
    #[test]
    fn what_cannot_be_carried_is_left_to_the_cli() {
        let (_root, home, work) = home_and_worktree();
        let a = at_home(&home);
        let sp = in_dir(StepKind::Develop, &work);
        let left = |why: &str| {
            let c = a.build_command(&sp, None).unwrap();
            assert!(excluded(&c).is_empty(), "{why}");
            assert_eq!(appended(&c), preamble(StepKind::Develop), "{why}");
        };
        let project = work.join("CLAUDE.md");
        for text in ["see @docs/more.md\n", "<!-- a note -->\n"] {
            std::fs::write(&project, text).unwrap();
            left(text);
        }
        std::fs::write(&project, "x".repeat(200_000)).unwrap();
        left("too long");
        std::fs::write(&project, [0xff, 0xfe]).unwrap();
        left("not text");
        std::fs::write(&project, "plain\n").unwrap();
        assert_eq!(
            excluded(&a.build_command(&sp, None).unwrap()).len(),
            2,
            "carried again"
        );
        for name in ["CLAUDE.local.md", "AGENTS.md", "../AGENTS.md"] {
            std::fs::write(work.join(name), "x").unwrap();
            left(name);
            std::fs::remove_file(work.join(name)).unwrap();
        }
        std::fs::create_dir_all(home.join(".claude/rules")).unwrap();
        left("rules");
    }

    #[cfg(unix)]
    #[test]
    fn a_resume_excludes_what_its_conversation_began_with() {
        let (_root, home, work) = home_and_worktree();
        let a = at_home(&home);
        let sp = in_dir(StepKind::Develop, &work);
        let new = a.build_command(&sp, None).unwrap();
        let dir = home.join(".claude/projects/-w");
        std::fs::create_dir_all(&dir).unwrap();
        let record = |id: &str, prompt: &str| {
            let line = json!({"type": "attachment", "attachment":
                {"type": "prompt_snapshot", "systemPrompt": ["base", prompt]}});
            std::fs::write(dir.join(format!("{id}.jsonl")), format!("{line}\n")).unwrap();
        };
        record("new", &appended(&new));
        record("before", &preamble(StepKind::Develop));
        let resumed = |id: &str| a.build_command(&sp, Some((id, "go on"))).unwrap();
        let c = resumed("new");
        assert_eq!(excluded(&c), excluded(&new));
        assert_eq!(appended(&c), appended(&new));
        // Begun before the files were carried, or with no record: the CLI keeps them.
        for id in ["before", "unknown"] {
            assert!(excluded(&resumed(id)).is_empty(), "{id}");
        }
    }

    #[test]
    fn a_definitions_tool_list_narrows_what_the_agent_is_allowed() {
        let a = adapter(&[("ANTHROPIC_BASE_URL", "http://127.0.0.1:1")]);
        let mut sp = spec(StepKind::Develop);
        sp.tools = Some(vec!["submit_change".into(), "report_progress".into()]);
        let c = a.build_command(&sp, None).unwrap();
        let joined = c.args.join(" ");
        assert!(
            joined.contains("mcp__mason__submit_change")
                && joined.contains("mcp__mason__report_progress")
        );
        assert!(
            !joined.contains("mcp__mason__run_check") && !joined.contains("mcp__mason__ask"),
            "{joined}"
        );
        let cfg = std::fs::read_to_string(
            c.args[c.args.iter().position(|x| x == "--mcp-config").unwrap() + 1].clone(),
        )
        .unwrap();
        assert!(
            cfg.contains("MASON_TOOLS") && cfg.contains("submit_change,report_progress"),
            "{cfg}"
        );
    }

    #[test]
    fn the_preamble_is_always_appended() {
        let (_root, home, _work) = home_and_worktree();
        let none = adapter(&[("ANTHROPIC_BASE_URL", "http://127.0.0.1:1")]);
        for a in [none, at_home(&home)] {
            let c = a.build_command(&spec(StepKind::Explore), None).unwrap();
            let p = appended(&c);
            assert!(
                p.starts_with(&preamble(StepKind::Explore))
                    && p.contains("No human is watching")
                    && p.contains("submit_plan")
                    && p.contains("read-only step")
            );
        }
    }

    #[test]
    fn every_session_is_given_the_command_guard() {
        let a = adapter(&[("ANTHROPIC_BASE_URL", "http://127.0.0.1:1")]);
        let mut sp = spec(StepKind::Develop);
        sp.env = vec![("MASON_GUARD_WORKTREE".into(), "/".into())];
        for resume in [None, Some(("sess-1", "note"))] {
            let c = a.build_command(&sp, resume).unwrap();
            let after = |flag: &str| {
                let at = c.args.iter().position(|x| x == flag).unwrap();
                PathBuf::from(&c.args[at + 1])
            };
            let file = after("--settings");
            assert_eq!(file.parent(), after("--mcp-config").parent());
            let v: Value = serde_json::from_str(&std::fs::read_to_string(file).unwrap()).unwrap();
            let hook = &v["hooks"]["PreToolUse"][0];
            assert_eq!(hook["matcher"], "Bash");
            let command = hook["hooks"][0]["command"].as_str().unwrap();
            // Joined as `write_settings` joins it: the separator differs on Windows.
            let mason = a
                .mcp_bin
                .with_file_name(format!("mason{}", std::env::consts::EXE_SUFFIX));
            let guard = format!("'{}' hook guard ||", mason.display());
            assert!(command.starts_with(&guard), "{command}");
            assert!(command.contains("exit 2"), "{command}");
            let edit = &v["hooks"]["PreToolUse"][2];
            assert_eq!(edit["matcher"], "Edit|Write|MultiEdit");
            let command = edit["hooks"][0]["command"].as_str().unwrap();
            assert_eq!(command, format!("'{}' hook edit", mason.display()));
            let env = |k: &str| {
                let all: Vec<&str> = c
                    .env
                    .iter()
                    .filter(|(ek, _)| ek == k)
                    .map(|(_, v)| v.as_str())
                    .collect();
                all
            };
            assert_eq!(env("MASON_GUARD_WORKTREE"), ["/work"]);
            assert_eq!(
                env("MASON_GUARD_STATE"),
                [a.state_dir.display().to_string()]
            );
        }
    }

    #[test]
    fn the_edit_check_hooks_are_added_only_with_an_edit_check() {
        let mut a = adapter(&[("ANTHROPIC_BASE_URL", "http://127.0.0.1:1")]);
        let c = a.build_command(&spec(StepKind::Develop), None).unwrap();
        let plain = settings_of(&c)["hooks"].clone();
        assert_eq!(plain.as_object().unwrap().len(), 1, "{plain}");
        assert_eq!(plain["PreToolUse"].as_array().unwrap().len(), 3);
        let dir = |c: &AgentCommand| {
            let at = c.args.iter().position(|x| x == "--settings").unwrap();
            PathBuf::from(&c.args[at + 1])
        };
        assert!(!dir(&c).with_file_name("edit_check.json").exists());

        a.edit_checks = vec![EditCheck {
            language: "rust".into(),
            globs: vec!["**/*.rs".into()],
            command: vec!["rustfmt".into(), "{file}".into()],
        }];
        let c = a.build_command(&spec(StepKind::Develop), None).unwrap();
        let hooks = settings_of(&c)["hooks"].clone();
        let pre = hooks["PreToolUse"].as_array().unwrap();
        assert_eq!(pre.len(), 4);
        let post = hooks["PostToolUse"].as_array().unwrap();
        assert_eq!(post.len(), 1);
        let policy = dir(&c).with_file_name("edit_check.json");
        for (entry, sub) in [(&pre[3], "edit-snapshot"), (&post[0], "edit-check")] {
            assert_eq!(entry["matcher"], "Edit|Write|MultiEdit");
            let command = entry["hooks"][0]["command"].as_str().unwrap();
            let tail = format!(" hook {sub} --policy '{}'", policy.display());
            assert!(command.ends_with(&tail), "{command}");
        }
        let text = std::fs::read_to_string(policy).unwrap();
        let read = EditPolicy::from_json(&serde_json::from_str(&text).unwrap()).unwrap();
        assert_eq!(read.worktree, PathBuf::from("/work"));
        assert_eq!(read.checks, a.edit_checks);
    }

    #[test]
    fn every_step_kind_is_given_the_skill_tool() {
        let a = adapter(&[("ANTHROPIC_BASE_URL", "http://127.0.0.1:1")]);
        for kind in [
            StepKind::Explore,
            StepKind::Develop,
            StepKind::Review,
            StepKind::Diagnose,
            StepKind::Validate,
            StepKind::Chat,
            StepKind::Health,
            StepKind::Triage,
            StepKind::TrustReview,
            StepKind::Critique,
            StepKind::Refine,
            StepKind::Judge,
            StepKind::Challenge,
        ] {
            let c = a.build_command(&spec(kind), None).unwrap();
            let at = |flag: &str| c.args.iter().position(|x| x == flag).unwrap();
            assert!(c.args[at("--tools") + 1].split(',').any(|t| t == "Skill"));
            let allowed = &c.args[at("--allowedTools") + 1..at("--disallowedTools")];
            assert!(allowed.iter().any(|t| t == "Skill"), "{kind:?}");
        }
    }

    fn settings_of(c: &AgentCommand) -> Value {
        let at = c.args.iter().position(|x| x == "--settings").unwrap();
        serde_json::from_str(&std::fs::read_to_string(&c.args[at + 1]).unwrap()).unwrap()
    }

    #[test]
    fn project_skills_are_passed_as_a_plugin_of_the_sessions_own() {
        let mut a = adapter(&[("ANTHROPIC_BASE_URL", "http://127.0.0.1:1")]);
        let c = a.build_command(&spec(StepKind::Review), None).unwrap();
        assert!(
            !c.args.iter().any(|x| x == "--plugin-dir"),
            "no skills, no directory"
        );
        a.skills.project = vec![crate::skills::SkillFile {
            path: "review/SKILL.md".into(),
            data: b"---\nname: review\n---\nbody\n".to_vec(),
            executable: false,
        }];
        let dir_of = |c: &AgentCommand| {
            let at = c.args.iter().position(|x| x == "--plugin-dir").unwrap();
            PathBuf::from(&c.args[at + 1])
        };
        let first = a.build_command(&spec(StepKind::Review), None).unwrap();
        let again = a
            .build_command(&spec(StepKind::Review), Some(("sess-1", "note")))
            .unwrap();
        assert_ne!(dir_of(&first), dir_of(&again), "per session");
        for c in [&first, &again] {
            let dir = dir_of(c);
            assert!(dir.starts_with(&a.state_dir));
            assert!(dir.join("skills/review/SKILL.md").is_file());
            let hook = &settings_of(c)["hooks"]["PreToolUse"][1];
            assert_eq!(hook["matcher"], "Skill");
            let command = hook["hooks"][0]["command"].as_str().unwrap();
            assert!(command.contains(" hook skill --policy '"), "{command}");
            assert!(command.contains("exit 2"), "{command}");
            let policy = dir.with_file_name("skills.json");
            assert!(command.contains(&policy.display().to_string()));
            assert!(std::fs::read_to_string(policy)
                .unwrap()
                .contains("mason:review"));
        }
    }

    #[test]
    fn user_skills_off_is_written_into_the_sessions_settings() {
        let home = tempfile::tempdir().unwrap();
        let md = home.path().join(".claude/skills/owners/SKILL.md");
        std::fs::create_dir_all(md.parent().unwrap()).unwrap();
        std::fs::write(md, "x").unwrap();
        let mut a = adapter(&[
            ("ANTHROPIC_BASE_URL", "http://127.0.0.1:1"),
            ("HOME", &home.path().display().to_string()),
        ]);
        let c = a.build_command(&spec(StepKind::Develop), None).unwrap();
        assert!(settings_of(&c)["skillOverrides"]["owners"].is_null());
        a.skills.user = false;
        let c = a.build_command(&spec(StepKind::Develop), None).unwrap();
        assert_eq!(settings_of(&c)["skillOverrides"]["owners"], "off");
        assert!(
            !c.args.iter().any(|x| x == "--setting-sources"),
            "the rest of the owner's settings still apply"
        );
    }

    #[test]
    fn user_memory_is_off_in_the_sessions_settings_unless_the_project_asks() {
        let mut a = adapter(&[("ANTHROPIC_BASE_URL", "http://127.0.0.1:1")]);
        let launches = |a: &ClaudeAdapter| {
            [
                a.build_command(&spec(StepKind::Develop), None),
                a.build_command(&spec(StepKind::Review), None),
                a.build_command(&spec(StepKind::Develop), Some(("sess-1", "note"))),
            ]
            .map(|c| settings_of(&c.unwrap()))
        };
        for s in launches(&a) {
            assert_eq!(s["autoMemoryEnabled"], false);
        }
        a.user_memory = true;
        for s in launches(&a) {
            assert!(s.get("autoMemoryEnabled").is_none(), "{s}");
        }
    }

    #[test]
    fn edit_write_and_multiedit_calls_make_file_edit_events_capped() {
        let mut st = ParseState::default();
        let big = "é".repeat(mason_adapter_api::FILE_EDIT_TEXT_MAX);
        let line = |blocks: Value| {
            serde_json::json!({"type":"assistant","message":{"content":blocks}}).to_string()
        };
        let edits = |ev: Vec<AgentEvent>| -> Vec<AgentEvent> {
            ev.into_iter()
                .filter(|e| matches!(e, AgentEvent::FileEdit { .. }))
                .collect()
        };
        let ev = edits(parse_line(
            &line(serde_json::json!([
                {"type":"tool_use","id":"1","name":"Edit","input":{"file_path":"a.rs","old_string":"x","new_string":"y"}},
                {"type":"tool_use","id":"2","name":"Write","input":{"file_path":"b.rs","content":"hi"}},
                {"type":"tool_use","id":"3","name":"Read","input":{"file_path":"c.rs"}}
            ])),
            &mut st,
        ));
        let fe =
            |tool: &str, path: &str, old: Option<&str>, new: &str, turn| AgentEvent::FileEdit {
                tool: tool.into(),
                path: path.into(),
                old: old.map(str::to_string),
                new: new.into(),
                truncated: false,
                turn,
            };
        assert_eq!(
            ev,
            [
                fe("Edit", "a.rs", Some("x"), "y", 1),
                fe("Write", "b.rs", None, "hi", 1)
            ]
        );
        let ev = edits(parse_line(
            &line(serde_json::json!([
                {"type":"tool_use","id":"4","name":"MultiEdit","input":{"file_path":"d.rs","edits":[
                    {"old_string":"a","new_string":"b"},{"old_string":"b","new_string":big}]}}
            ])),
            &mut st,
        ));
        assert_eq!(ev.len(), 2);
        assert_eq!(ev[0], fe("MultiEdit", "d.rs", Some("a"), "b", 2));
        let AgentEvent::FileEdit { new, truncated, .. } = &ev[1] else {
            panic!()
        };
        assert!(*truncated);
        assert_eq!(new.len(), mason_adapter_api::FILE_EDIT_TEXT_MAX);
    }

    #[test]
    fn a_skill_call_is_reported_by_name() {
        let mut st = ParseState::default();
        let ev = parse_line(
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"t","name":"Skill","input":{"skill":"mason:review"}}]}}"#,
            &mut st,
        );
        assert_eq!(
            ev,
            [
                AgentEvent::Skill {
                    name: "mason:review".into()
                },
                AgentEvent::ToolCall {
                    name: "Skill".into(),
                    summary: "Using skill mason:review".into()
                }
            ]
        );
    }

    #[test]
    fn text_deltas_of_the_captured_partial_stream_precede_the_whole_text() {
        let (ev, _) = parse("real_partial_messages.jsonl");
        let deltas: Vec<&str> = ev
            .iter()
            .filter_map(|e| match e {
                AgentEvent::TextDelta(t) => Some(t.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(deltas, ["Reading the file.", "The file ", "says hello."]);
        // The whole texts still arrive, and they are what is kept.
        let texts: Vec<&str> = ev
            .iter()
            .filter_map(|e| match e {
                AgentEvent::Text(t) => Some(t.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(texts, ["Reading the file.", "The file says hello."]);
        // A delta comes before the text it belongs to.
        let first_delta = ev
            .iter()
            .position(|e| matches!(e, AgentEvent::TextDelta(_)));
        let first_text = ev.iter().position(|e| matches!(e, AgentEvent::Text(_)));
        assert!(first_delta < first_text);
    }

    #[test]
    fn a_subagents_deltas_and_other_deltas_are_not_the_chats_text() {
        let mut st = ParseState::default();
        let sub = r#"{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"inner"}},"parent_tool_use_id":"toolu_1"}"#;
        let json = r#"{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"{"}},"parent_tool_use_id":null}"#;
        assert!(parse_line(sub, &mut st).is_empty());
        assert!(parse_line(json, &mut st).is_empty());
    }

    #[test]
    fn the_claude_adapter_says_it_streams_text() {
        let a = adapter(&[("ANTHROPIC_BASE_URL", "http://127.0.0.1:1")]);
        assert!(a.capabilities().text_deltas);
    }

    #[test]
    fn an_account_credit_is_the_commit_attribution_of_a_writing_session() {
        let attribution = |a: &ClaudeAdapter, step, resume| {
            let c = a.build_command(&spec(step), resume).unwrap();
            let at = c.args.iter().position(|x| x == "--settings").unwrap();
            let v: Value =
                serde_json::from_str(&std::fs::read_to_string(&c.args[at + 1]).unwrap()).unwrap();
            v["attribution"]["commit"].as_str().map(String::from)
        };
        let mut a = adapter(&[]);
        assert_eq!(attribution(&a, StepKind::Develop, None), None);
        let credit = mason_adapter_api::credit::Credit::parse("Qwen4 <noreply@qwen.ai>").unwrap();
        a.signing = mason_adapter_api::credit::Signing::As(credit.clone());
        for resume in [None, Some(("s1", "go on"))] {
            assert_eq!(
                attribution(&a, StepKind::Develop, resume),
                Some(credit.line())
            );
        }
        assert_eq!(attribution(&a, StepKind::Explore, None), None);
        a.signing = mason_adapter_api::credit::Signing::Off;
        assert_eq!(attribution(&a, StepKind::Develop, None), None);
    }

    #[test]
    fn resume_sends_the_note_and_not_the_original_prompt() {
        let a = adapter(&[("ANTHROPIC_BASE_URL", "http://127.0.0.1:1")]);
        let sp = spec(StepKind::Develop);
        let first = a.build_command(&sp, None).unwrap();
        assert_eq!(first.stdin, "do the thing");
        assert!(!first.args.contains(&"--resume".to_string()));
        let again = a
            .build_command(&sp, Some(("sess-1", "Check finished: green.")))
            .unwrap();
        assert_eq!(again.stdin, "Check finished: green.");
        let at = again.args.iter().position(|x| x == "--resume").unwrap();
        assert_eq!(again.args[at + 1], "sess-1");
    }

    #[test]
    fn a_local_model_session_gets_its_endpoint_token_and_model_and_no_login() {
        let mut a = adapter(&[
            ("PATH", "/usr/bin"),
            ("ANTHROPIC_API_KEY", "inherited"),
            ("ANTHROPIC_AUTH_TOKEN", "inherited"),
            ("CLAUDE_CODE_OAUTH_TOKEN", "inherited"),
            ("CLAUDE_CODE_USE_BEDROCK", "1"),
            ("ANTHROPIC_BASE_URL", "https://api.anthropic.com"),
        ]);
        a.local_base_url = Some("http://127.0.0.1:11434".into());
        let mut sp = spec(StepKind::Develop);
        sp.model = Some("qwen3-coder:30b".into());
        let c = a.build_command(&sp, None).unwrap();
        let get = |k: &str| {
            c.env
                .iter()
                .find(|(ek, _)| ek == k)
                .map(|(_, v)| v.as_str())
        };
        assert_eq!(get("ANTHROPIC_BASE_URL"), Some("http://127.0.0.1:11434"));
        assert_eq!(get("ANTHROPIC_AUTH_TOKEN"), Some(LOCAL_PLACEHOLDER_TOKEN));
        assert_eq!(get("ANTHROPIC_API_KEY"), None);
        assert_eq!(get("CLAUDE_CODE_OAUTH_TOKEN"), None);
        assert_eq!(get("CLAUDE_CODE_USE_BEDROCK"), None);
        assert_eq!(get("ANTHROPIC_SMALL_FAST_MODEL"), Some("qwen3-coder:30b"));
        let at = c.args.iter().position(|x| x == "--model").unwrap();
        assert_eq!(c.args[at + 1], "qwen3-coder:30b");
        // Without it set, the login stays as it was.
        let b = adapter(&[
            ("ANTHROPIC_API_KEY", "inherited"),
            ("ANTHROPIC_BASE_URL", "http://127.0.0.1:1"),
        ]);
        let c = b.build_command(&spec(StepKind::Develop), None).unwrap();
        assert!(c
            .env
            .iter()
            .any(|(k, v)| k == "ANTHROPIC_API_KEY" && v == "inherited"));
    }
    #[test]
    fn a_refused_write_is_reported_with_the_change_it_asked_for() {
        let mut st = ParseState::new(Dialect::Claude);
        let call = r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"w1","name":"Edit","input":{"file_path":"gradle/wrapper/gradle-wrapper.properties","old_string":"8.5","new_string":"8.7"}}]}}"#;
        let denied = r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"w1","is_error":true,"content":"Permission to use Edit has been denied because Claude Code is running in don't ask mode."}]}}"#;
        assert!(!parse_line(call, &mut st)
            .iter()
            .any(|e| matches!(e, AgentEvent::Denied { .. })));
        let evs = parse_line(denied, &mut st);
        assert!(
            evs.iter()
                .any(|e| matches!(e, AgentEvent::Denied { path, old, new, .. }
                if path == "gradle/wrapper/gradle-wrapper.properties"
                    && old.as_deref() == Some("8.5") && new == "8.7")),
            "{evs:?}"
        );
    }

    #[test]
    fn a_failed_bash_call_is_a_tool_error_with_its_program_and_exit_code() {
        let mut st = ParseState::new(Dialect::Claude);
        let call = r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"b1","name":"Bash","input":{"command":"cd /w/t1 && gh pr view 12"}}]}}"#;
        let failed = r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"b1","is_error":true,"content":"Exit code 4\nTo get started with GitHub CLI, please run:  gh auth login\nYou are not logged into any GitHub hosts."}]}}"#;
        parse_line(call, &mut st);
        let evs = parse_line(failed, &mut st);
        assert_eq!(
            evs,
            vec![AgentEvent::ToolError {
                tool: "Bash".into(),
                command: "gh".into(),
                exit: Some(4),
                line: "You are not logged into any GitHub hosts.".into(),
            }]
        );
        // The answer is used up: the same id again reports nothing.
        assert!(parse_line(failed, &mut st).is_empty());
    }

    #[test]
    fn a_failed_mcp_call_is_a_tool_error_and_a_good_one_is_not() {
        let mut st = ParseState::new(Dialect::Claude);
        let call = r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"m1","name":"mcp__mason__fetch_ci","input":{"run":7}},{"type":"tool_use","id":"m2","name":"Read","input":{"file_path":"a"}}]}}"#;
        let failed = r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"m1","is_error":true,"content":[{"type":"text","text":"MCP error -32603: HTTP 403 from the daemon"}]},{"type":"tool_result","tool_use_id":"m2","content":"fine"}]}}"#;
        parse_line(call, &mut st);
        let evs = parse_line(failed, &mut st);
        assert_eq!(
            evs,
            vec![AgentEvent::ToolError {
                tool: "mcp__mason__fetch_ci".into(),
                command: String::new(),
                exit: None,
                line: "MCP error -32603: HTTP 403 from the daemon".into(),
            }]
        );
    }

    #[test]
    fn an_ordinary_tool_error_is_not_a_denial() {
        let mut st = ParseState::new(Dialect::Claude);
        let call = r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"w2","name":"Edit","input":{"file_path":"a","old_string":"x","new_string":"y"}}]}}"#;
        let bad = r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"w2","is_error":true,"content":"String to replace not found in file."}]}}"#;
        parse_line(call, &mut st);
        assert!(parse_line(bad, &mut st).is_empty());
    }
}
