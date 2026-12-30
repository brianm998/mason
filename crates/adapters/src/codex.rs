// SPDX-License-Identifier: GPL-3.0-or-later

//! The Codex CLI adapter: the second agent, here to show the agent interface is
//! neutral. It runs `codex exec --json`, gives the CLI the step contract through
//! an MCP server entry, and turns its JSONL events into [`AgentEvent`]s.
//!
//! The event format below is written from the shape of `codex exec --json` as
//! its documentation describes it; Codex was not installed where this was
//! built, so the parser is checked against fixtures in that shape and not
//! against the real CLI (docs/stages/s20.md says so). Everything the step
//! runner needs (resume, the outcome classes, the sandbox) goes through the
//! same code as Claude's.

use crate::claude::{
    clip, launch_process, num, sanitized_env_for, AgentCommand, Dialect, ParseState, ResultInfo,
};
use mason_adapter_api::contract::preamble;
use mason_adapter_api::credit::{instruction, Credit, Signing};
use mason_adapter_api::{
    netguard, AdapterError, AgentAdapter, AgentCaps, AgentEvent, BillingKind, Blocked, BlockedWhy,
    ModelInfo, SessionHandle, SessionSpec, TokenReport, UsageModel, UsageSnapshot, Window,
    WindowSpec, WindowState,
};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

const PREFIXES: &[&str] = &["LC_", "OPENAI_", "CODEX_"];

/// The efforts this provider's CLI accepts (the current models refuse `minimal`).
///
/// With no catalogue to read (see [`CodexAdapter::catalogue`]) this is the whole list: the union
/// of the efforts the CLI's own catalogue has shown, `ultra` among them.
pub const EFFORT_LEVELS: [&str; 6] = ["low", "medium", "high", "xhigh", "max", "ultra"];

/// Every effort name the CLI has ever taken, weakest first: the scale a refused effort is
/// moved along to the nearest one the model does accept.
const EFFORT_SCALE: [&str; 7] = ["minimal", "low", "medium", "high", "xhigh", "max", "ultra"];

/// The quoted words (`'low'`, `"high"`) of `text`, in order.
fn quoted(text: &str) -> Vec<String> {
    let mut out = vec![];
    let mut open: Option<(char, usize)> = None;
    for (i, c) in text.char_indices() {
        match open {
            None if c == '\'' || c == '"' => open = Some((c, i + 1)),
            Some((q, from)) if c == q => {
                out.push(text[from..i].to_string());
                open = None;
            }
            _ => {}
        }
    }
    out
}

/// The effort of `supported` nearest to `asked` along [`EFFORT_SCALE`] (the stronger one on a
/// tie). `None` when `asked` is itself supported, is not on the scale, or nothing supported is.
fn nearest_effort(asked: &str, supported: &[String]) -> Option<String> {
    let rank = |e: &str| EFFORT_SCALE.iter().position(|x| *x == e);
    let want = rank(&asked.to_lowercase())?;
    if supported.iter().any(|e| e.eq_ignore_ascii_case(asked)) {
        return None;
    }
    supported
        .iter()
        .filter_map(|e| rank(&e.to_lowercase()))
        .min_by_key(|r| (r.abs_diff(want), std::cmp::Reverse(*r)))
        .map(|r| EFFORT_SCALE[r].to_string())
}

/// The models in a `models_cache.json` text, in `priority` order. Lenient: unknown fields are
/// skipped, an entry with no `slug` is skipped, and anything unreadable or empty is `None`.
fn parse_catalogue(text: &str) -> Option<Vec<ModelInfo>> {
    let v: Value = serde_json::from_str(text).ok()?;
    let mut rows: Vec<(i64, ModelInfo)> = v
        .get("models")?
        .as_array()?
        .iter()
        .filter_map(|m| {
            let slug = m.get("slug")?.as_str()?.to_string();
            let efforts = m
                .get("supported_reasoning_levels")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(|l| l.get("effort").and_then(Value::as_str))
                        .map(String::from)
                        .collect()
                })
                .unwrap_or_default();
            let info = ModelInfo {
                display_name: m
                    .get("display_name")
                    .and_then(Value::as_str)
                    .unwrap_or(&slug)
                    .to_string(),
                offered: m.get("visibility").and_then(Value::as_str) == Some("list"),
                efforts,
                default_effort: m
                    .get("default_reasoning_level")
                    .and_then(Value::as_str)
                    .map(String::from),
                description: m
                    .get("description")
                    .and_then(Value::as_str)
                    .map(|d| d.lines().next().unwrap_or("").trim().to_string())
                    .unwrap_or_default(),
                context_window: m.get("context_window").and_then(Value::as_u64),
                slug,
            };
            Some((
                m.get("priority")
                    .and_then(Value::as_i64)
                    .unwrap_or(i64::MAX),
                info,
            ))
        })
        .collect();
    if rows.is_empty() {
        return None;
    }
    rows.sort_by_key(|(p, _)| *p);
    Some(rows.into_iter().map(|(_, m)| m).collect())
}

type Cached = (PathBuf, SystemTime, Arc<Vec<ModelInfo>>);

/// The parsed catalogues by file, each kept while the file's mtime stays the same.
static CATALOGUES: Mutex<Vec<Cached>> = Mutex::new(Vec::new());

/// The catalogue file under `home`, parsed once per mtime. Missing or unreadable: `None`.
fn catalogue_at(home: &Path) -> Option<Arc<Vec<ModelInfo>>> {
    let file = home.join("models_cache.json");
    let mtime = std::fs::metadata(&file).ok()?.modified().ok()?;
    let mut cache = CATALOGUES.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, _, c)) = cache.iter().find(|(f, t, _)| *f == file && *t == mtime) {
        return Some(c.clone());
    }
    let parsed = std::fs::read_to_string(&file)
        .ok()
        .and_then(|t| parse_catalogue(&t))
        .map(Arc::new);
    cache.retain(|(f, _, _)| *f != file);
    if let Some(c) = &parsed {
        cache.push((file, mtime, c.clone()));
    }
    parsed
}

/// A 400 `unsupported_value` refusal of the reasoning effort in a failure message, as the
/// nearest effort the model does take (task 2793). `asked` is the effort the session was
/// started with. `None` when the message is anything else, or names no usable effort.
pub fn refused_effort_fallback(msg: &str, asked: &str) -> Option<String> {
    let low = msg.to_lowercase();
    if !(low.contains("unsupported value") || low.contains("unsupported_value")) {
        return None;
    }
    let (head, tail) = low.split_once("supported values are")?;
    let names_effort = low.contains("reasoning.effort")
        || low.contains("reasoning_effort")
        || quoted(head).iter().any(|q| q == &asked.to_lowercase());
    if !names_effort {
        return None;
    }
    let rank = |e: &str| EFFORT_SCALE.iter().position(|x| *x == e);
    let want = rank(&asked.to_lowercase())?;
    let supported: Vec<usize> = quoted(tail)
        .iter()
        .filter_map(|q| rank(q))
        .filter(|r| *r != want)
        .collect();
    // The nearest; on a tie the stronger one.
    supported
        .into_iter()
        .min_by_key(|r| (r.abs_diff(want), std::cmp::Reverse(*r)))
        .map(|r| EFFORT_SCALE[r].to_string())
}

/// The model in the last `turn_context` line of a session file. `None` when the file cannot be
/// read, holds no such line, or that line names none.
fn last_model(file: &Path) -> Option<String> {
    let text = std::fs::read_to_string(file).ok()?;
    let turn = text.lines().rev().find_map(|l| {
        let v: Value = serde_json::from_str(l).ok()?;
        (v["type"] == "turn_context").then_some(v)
    })?;
    turn["payload"]["model"]
        .as_str()
        .filter(|m| !m.is_empty())
        .map(String::from)
}

/// A session preceded by the model MASON knows it runs: `codex exec --json` never names it,
/// so the adapter does (task 3794).
struct Named {
    inner: Box<dyn SessionHandle>,
    first: Option<String>,
}

impl Named {
    /// `inner`, or `inner` preceded by its model when that is known.
    fn wrap(inner: Box<dyn SessionHandle>, model: Option<String>) -> Box<dyn SessionHandle> {
        match model {
            None => inner,
            Some(m) => Box::new(Named {
                inner,
                first: Some(m),
            }),
        }
    }
}

impl SessionHandle for Named {
    fn session_id(&self) -> Option<mason_adapter_api::SessionId> {
        self.inner.session_id()
    }
    fn next_event(&mut self) -> Option<AgentEvent> {
        match self.first.take() {
            Some(m) => Some(AgentEvent::Model(m)),
            None => self.inner.next_event(),
        }
    }
    fn canceller(&self) -> mason_adapter_api::Canceller {
        self.inner.canceller()
    }
    fn invocation_id(&self) -> Option<String> {
        self.inner.invocation_id()
    }
}

/// What a retry of a refused session repeats.
enum Again {
    Start,
    Resume { id: String, note: String },
}

/// A session that, once, relaunches itself at the nearest supported effort when the model
/// refuses the one it was given. The refusal is the provider's configuration, not the task's.
struct EffortRetry {
    adapter: CodexAdapter,
    spec: SessionSpec,
    again: Again,
    inner: Box<dyn SessionHandle>,
    cur: std::sync::Arc<std::sync::Mutex<mason_adapter_api::Canceller>>,
    retried: bool,
    queued: std::collections::VecDeque<AgentEvent>,
}

impl EffortRetry {
    fn wrap(
        adapter: &CodexAdapter,
        spec: &SessionSpec,
        again: Again,
        inner: Box<dyn SessionHandle>,
        first: Option<AgentEvent>,
    ) -> Box<dyn SessionHandle> {
        if spec.effort.is_none() {
            return inner;
        }
        let cur = std::sync::Arc::new(std::sync::Mutex::new(inner.canceller()));
        Box::new(EffortRetry {
            adapter: adapter.clone(),
            spec: spec.clone(),
            again,
            inner,
            cur,
            retried: false,
            queued: first.into_iter().collect(),
        })
    }

    fn relaunch(&mut self, asked: &str, used: &str, detail: &str) -> bool {
        let mut spec = self.spec.clone();
        spec.effort = Some(used.to_string());
        let cmd = match &self.again {
            Again::Start => self.adapter.build_command(&spec, None),
            Again::Resume { id, note } => self.adapter.build_command(&spec, Some((id, note))),
        };
        let Ok(cmd) = cmd else { return false };
        let Ok(cmd) = crate::sandbox::apply(cmd, self.adapter.sandbox.as_ref()) else {
            return false;
        };
        let Ok(h) = launch_process(self.adapter.host.as_ref(), cmd, &spec, Dialect::Codex) else {
            return false;
        };
        *self.cur.lock().unwrap_or_else(|e| e.into_inner()) = h.canceller();
        self.inner = h;
        self.queued.push_back(AgentEvent::EffortRetry {
            asked: asked.to_string(),
            used: used.to_string(),
            detail: clip(detail, 300),
        });
        true
    }
}

impl SessionHandle for EffortRetry {
    fn session_id(&self) -> Option<mason_adapter_api::SessionId> {
        self.inner.session_id()
    }

    fn next_event(&mut self) -> Option<AgentEvent> {
        if let Some(e) = self.queued.pop_front() {
            return Some(e);
        }
        let ev = self.inner.next_event()?;
        if let (AgentEvent::Finished(mason_adapter_api::Outcome::Crash { detail }), false) =
            (&ev, self.retried)
        {
            let asked = self.spec.effort.clone().unwrap_or_default();
            if let Some(used) = refused_effort_fallback(detail, &asked) {
                self.retried = true;
                let detail = detail.clone();
                if self.relaunch(&asked, &used, &detail) {
                    return self.queued.pop_front();
                }
            }
        }
        Some(ev)
    }

    fn canceller(&self) -> mason_adapter_api::Canceller {
        let cur = self.cur.clone();
        std::sync::Arc::new(move || {
            let f = cur.lock().unwrap_or_else(|e| e.into_inner()).clone();
            f()
        })
    }

    fn invocation_id(&self) -> Option<String> {
        self.inner.invocation_id()
    }
}

#[derive(Clone, Debug)]
pub struct CodexAdapter {
    /// The `codex` executable (or a scripted stand-in).
    pub bin: PathBuf,
    /// The MCP bridge executable that exposes the step contract.
    pub mcp_bin: PathBuf,
    pub state_dir: PathBuf,
    pub parent_env: Option<Vec<(String, String)>>,
    pub host: Option<crate::hosted::HostLaunch>,
    pub sandbox: Option<crate::sandbox::SandboxPolicy>,
    /// The allowlist proxy the sandbox points at (s1413), kept running as long as
    /// the adapter is.
    pub egress: Option<std::sync::Arc<crate::egress::Proxy>>,
    /// How a session that may write signs its commits (task 4741).
    pub signing: mason_adapter_api::credit::Signing,
}

/// The email a Codex model's commits are credited with.
pub const VENDOR_EMAIL: &str = "noreply@openai.com";

/// A string as a TOML basic string, for `-c key=value`.
fn toml_str(s: &str) -> String {
    let mut o = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            '\t' => o.push_str("\\t"),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

/// The git directories of a linked worktree at `workdir`: the gitdir its `.git` file names and
/// that gitdir's `commondir`, real paths, those that exist. A plain checkout (`.git` is a
/// directory, inside the root already) or no repository gives none. Reads files only.
fn git_dirs(workdir: &std::path::Path) -> Vec<PathBuf> {
    let Ok(text) = std::fs::read_to_string(workdir.join(".git")) else {
        return vec![];
    };
    let Some(g) = text.lines().find_map(|l| l.strip_prefix("gitdir:")) else {
        return vec![];
    };
    let g = std::path::Path::new(g.trim());
    let gitdir = if g.is_absolute() {
        g.to_path_buf()
    } else {
        workdir.join(g)
    };
    let mut out = vec![];
    if gitdir.exists() {
        out.push(crate::sandbox::canon(&gitdir));
    }
    if let Ok(c) = std::fs::read_to_string(gitdir.join("commondir")) {
        let c = std::path::Path::new(c.trim());
        let common = if c.is_absolute() {
            c.to_path_buf()
        } else {
            gitdir.join(c)
        };
        if common.exists() {
            let common = crate::sandbox::canon(&common);
            if !out.contains(&common) {
                out.push(common);
            }
        }
    }
    out
}

/// The CLI's refusal of a writable root with a symlink in its path.
const SYMLINK_REFUSAL: &str = "symlinked writable roots are not supported";

/// The line of `text` that carries a refusal of the host's making (today only the symlinked
/// writable root), clipped. Such a refusal arrives on stderr or in a command's output while
/// the turn itself completes.
pub fn host_refusal_in(text: &str) -> Option<String> {
    text.lines()
        .find(|l| l.to_lowercase().contains(SYMLINK_REFUSAL))
        .map(|l| clip(l.trim(), 300))
}

impl CodexAdapter {
    pub fn new(
        bin: impl Into<PathBuf>,
        mcp_bin: impl Into<PathBuf>,
        state_dir: impl Into<PathBuf>,
    ) -> Self {
        CodexAdapter {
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

    /// The `CODEX_HOME` of this adapter's account, falling back to `~/.codex`.
    fn home(&self) -> Option<PathBuf> {
        home_from(self.parent_env.as_deref().unwrap_or(&[])).or_else(default_home)
    }

    /// The account's model catalogue (`models_cache.json`), in priority order. `None` when
    /// there is none to read; never an error.
    pub fn catalogue(&self) -> Option<Arc<Vec<ModelInfo>>> {
        catalogue_at(&self.home()?)
    }

    /// Why `m` is dropped (another provider's name, or one the catalogue does not list), or
    /// `None` when it passes to the CLI.
    fn unlisted_note(&self, m: &str) -> Option<String> {
        if let Some(owner) = mason_adapter_api::foreign_model("codex", m) {
            return Some(mason_adapter_api::foreign_model_note("codex", m, owner));
        }
        let cat = self.catalogue()?;
        (!cat.iter().any(|i| i.slug == m))
            .then(|| format!("asked for {m}, which codex does not list; codex ran its default"))
    }

    /// The note for a model name this adapter drops because it belongs to another provider or
    /// is not in the catalogue.
    pub fn foreign_note(&self, spec: &SessionSpec) -> Option<String> {
        self.unlisted_note(spec.model.as_deref()?)
    }

    /// The model to pass with `-m` and the model that runs, for a new session or (`thread`) a
    /// resumed one. A resumed thread with no usable model keeps its own, read from its session
    /// file; a new one gets the catalogue's first offered. `None` when unknown.
    fn models_of(
        &self,
        spec: &SessionSpec,
        thread: Option<&str>,
    ) -> (Option<String>, Option<String>) {
        // A claude model name never reaches this CLI (task 2961).
        let chosen = spec
            .model
            .as_ref()
            .filter(|m| self.unlisted_note(m).is_none())
            .cloned();
        if chosen.is_some() {
            return (chosen.clone(), chosen);
        }
        match thread {
            Some(id) => {
                let ran = self
                    .home()
                    .and_then(|h| session_file(&h.join("sessions"), id))
                    .and_then(|f| last_model(&f));
                (None, ran)
            }
            None => {
                let first = self
                    .catalogue()
                    .and_then(|c| c.iter().find(|i| i.offered).map(|i| i.slug.clone()));
                (first.clone(), first)
            }
        }
    }

    /// The catalogue's display name of `slug`, or the slug when it is not listed.
    fn display_name(&self, slug: &str) -> String {
        self.catalogue()
            .and_then(|c| {
                c.iter()
                    .find(|i| i.slug == slug)
                    .map(|i| i.display_name.clone())
            })
            .unwrap_or_else(|| slug.to_string())
    }

    /// The effort the session's model does take instead of the asked one, from the catalogue.
    /// The model is the chosen one, or the CLI's default (the first offered) when none passes.
    /// `None` when nothing needs to move or the catalogue does not know the model.
    fn effort_for(&self, spec: &SessionSpec) -> Option<String> {
        let asked = spec.effort.as_deref()?;
        let cat = self.catalogue()?;
        let chosen = spec
            .model
            .as_deref()
            .filter(|m| self.unlisted_note(m).is_none());
        let info = match chosen {
            Some(m) => cat.iter().find(|i| i.slug == m)?,
            None => cat.iter().find(|i| i.offered)?,
        };
        nearest_effort(asked, &info.efforts)
    }

    /// `spec` with its effort moved to one the model takes, and the note for it.
    fn settle_effort(&self, mut spec: SessionSpec) -> (SessionSpec, Option<AgentEvent>) {
        let ev = self.effort_for(&spec).map(|used| {
            let asked = spec.effort.clone().unwrap_or_default();
            spec.effort = Some(used.clone());
            AgentEvent::EffortRetry {
                detail: format!("the catalogue lists no {asked} for the model; ran {used}"),
                asked,
                used,
            }
        });
        (spec, ev)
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
        let env = sanitized_env_for(spec, parent, sock.as_deref(), PREFIXES);
        let base_url = env
            .iter()
            .find(|(k, _)| k == "OPENAI_BASE_URL")
            .map(|(_, v)| v.as_str());
        netguard::check_endpoint("OPENAI_BASE_URL", base_url)?;

        let mut args: Vec<String> = vec!["exec".into(), "--json".into()];
        // The CLI's own sandbox refuses a writable root with a symlink in its path, and
        // MASON's data dir is one: hand it the real path.
        let workdir = crate::sandbox::canon(&spec.workdir);
        args.extend(["-C".into(), workdir.display().to_string()]);
        // Read-only steps get no way to change the tree; the others may write
        // inside the worktree and nowhere else. Network stays off in both.
        let read_only = spec.access == Some(mason_adapter_api::Access::ReadOnly)
            || (spec.access.is_none() && spec.step.read_only());
        args.extend([
            "-s".into(),
            if read_only {
                "read-only"
            } else {
                "workspace-write"
            }
            .into(),
        ]);
        // A linked worktree keeps its git data in the main checkout, outside the writable
        // root: without it `git commit` is refused.
        if !read_only {
            for d in git_dirs(&workdir) {
                args.extend(["--add-dir".into(), d.display().to_string()]);
            }
        }
        let (pass, runs) = self.models_of(spec, resume.map(|(id, _)| id));
        let mut cfg = |k: &str, v: String| args.extend(["-c".into(), format!("{k}={v}")]);
        cfg("approval_policy", toml_str("never"));
        if let Some(m) = self.effort_for(spec).or_else(|| spec.effort.clone()) {
            cfg("model_reasoning_effort", toml_str(&m));
        }
        cfg(
            "mcp_servers.mason.command",
            toml_str(&self.mcp_bin.display().to_string()),
        );
        cfg("mcp_servers.mason.args", "[]".into());
        // With `approval_policy = "never"` the CLI refuses every MCP tool call of a server not
        // marked approved ("MCP tool call requires approval"), so no submission would ever land.
        cfg(
            "mcp_servers.mason.default_tools_approval_mode",
            toml_str("approve"),
        );
        let mut menv = vec![format!("MASON_STEP_KIND={}", toml_str(spec.step.name()))];
        if let Some(t) = &spec.tools {
            menv.push(format!("MASON_TOOLS={}", toml_str(&t.join(","))));
        }
        if let Some(s) = &sock {
            menv.push(format!(
                "MASON_CONTRACT_SOCK={}",
                toml_str(&s.display().to_string())
            ));
        }
        cfg(
            "mcp_servers.mason.env",
            format!("{{ {} }}", menv.join(", ")),
        );
        // The token is never an argument (`ps` shows those to every user): the CLI forwards the
        // named variable from its own environment (set by `sanitized_env_for`) to the server.
        if spec.contract.as_ref().and_then(|c| c.token()).is_some() {
            cfg(
                "mcp_servers.mason.env_vars",
                "[\"MASON_CONTRACT_TOKEN\"]".into(),
            );
        }
        cfg(
            "mcp_servers.mason.tool_timeout_sec",
            spec.tool_timeout.as_secs().max(1).to_string(),
        );
        // Not part of the prompt: on a resume stdin stays the note alone.
        if !read_only {
            let credit = match &self.signing {
                Signing::Off => None,
                Signing::As(c) => Some(c.clone()),
                Signing::Own => {
                    let name = runs.map_or_else(|| "Codex".into(), |m| self.display_name(&m));
                    Credit::new(&name, VENDOR_EMAIL)
                        .or_else(|_| Credit::new("Codex", VENDOR_EMAIL))
                        .ok()
                }
            };
            if let Some(c) = credit {
                cfg("developer_instructions", toml_str(&instruction(&c)));
            }
        }
        if let Some(m) = pass {
            args.extend(["-m".into(), m]);
        }
        let stdin = match resume {
            Some((id, note)) => {
                args.extend(["resume".into(), id.into()]);
                note.to_string()
            }
            // Codex has no system-prompt flag: the contract's preamble leads the prompt.
            None => format!("{}\n\n{}", preamble(spec.step), spec.prompt),
        };
        args.push("-".into());
        let _ = &self.state_dir;
        Ok(AgentCommand {
            program: self.bin.clone(),
            args,
            env,
            cwd: workdir,
            stdin,
        })
    }
}

impl AgentAdapter for CodexAdapter {
    fn name(&self) -> &'static str {
        "codex"
    }

    fn capabilities(&self) -> AgentCaps {
        let cat = self.catalogue();
        AgentCaps {
            resume: true,
            mcp: true,
            effort_levels: cat
                .as_ref()
                .map(|c| {
                    let mut v: Vec<String> = EFFORT_SCALE
                        .iter()
                        .filter(|e| c.iter().any(|m| m.efforts.iter().any(|x| x == **e)))
                        .map(|e| e.to_string())
                        .collect();
                    // An effort the scale does not know is still the CLI's.
                    for m in c.iter() {
                        for e in &m.efforts {
                            if !v.contains(e) {
                                v.push(e.clone());
                            }
                        }
                    }
                    v
                })
                .unwrap_or_else(|| EFFORT_LEVELS.map(String::from).to_vec()),
            usage_reports: true,
            plan_reports: false,
            text_deltas: false,
            reads_instructions: vec!["AGENTS.md".into()],
            skills: false,
            guard_hook: false,
            read_only_mode: true,
            model_on_resume: false,
            models: cat
                .iter()
                .flat_map(|c| c.iter())
                .filter(|m| m.offered)
                .map(|m| m.slug.clone())
                .collect(),
            model_efforts: cat.map(|c| c.to_vec()).unwrap_or_default(),
            ..Default::default()
        }
    }

    /// `codex exec --json` carries no limit figures; the CLI's session files do (decision
    /// 2378), so a subscription promises the windows read from them. Api billing promises none.
    fn usage_model(&self, billing: BillingKind) -> UsageModel {
        match billing {
            BillingKind::Subscription => UsageModel {
                windows: vec![
                    WindowSpec::new("seven_day", "Weekly", Some(7 * 86400)),
                    WindowSpec::new("five_hour", "5-hour", Some(5 * 3600)),
                ],
                utilization: true,
                overage: false,
                spend: false,
            },
            BillingKind::Api => UsageModel::default(),
        }
    }

    /// The last reading in the newest session file under `$CODEX_HOME/sessions`, with its own
    /// `observed_at`. Files only; the CLI is not run.
    fn probe_usage(&self, billing: BillingKind) -> Result<Option<UsageSnapshot>, AdapterError> {
        if billing != BillingKind::Subscription {
            return Ok(None);
        }
        let home = home_from(self.parent_env.as_deref().unwrap_or(&[]));
        let Some(home) = home.or_else(default_home) else {
            return Ok(None);
        };
        Ok(newest_session(&home.join("sessions")).and_then(|f| last_snapshot(&f, None)))
    }

    fn start(&self, spec: SessionSpec) -> Result<Box<dyn SessionHandle>, AdapterError> {
        let (spec, moved) = self.settle_effort(spec);
        let cmd = self.build_command(&spec, None)?;
        let cmd = crate::sandbox::apply(cmd, self.sandbox.as_ref())?;
        let runs = self.models_of(&spec, None).1;
        let h = launch_process(self.host.as_ref(), cmd, &spec, Dialect::Codex)?;
        let note = self.foreign_note(&spec);
        Ok(Named::wrap(
            mason_adapter_api::Warned::wrap(
                EffortRetry::wrap(self, &spec, Again::Start, h, moved),
                note,
            ),
            runs,
        ))
    }

    fn resume(
        &self,
        id: &str,
        note: String,
        spec: SessionSpec,
    ) -> Result<Box<dyn SessionHandle>, AdapterError> {
        let (spec, moved) = self.settle_effort(spec);
        let cmd = self.build_command(&spec, Some((id, &note)))?;
        let cmd = crate::sandbox::apply(cmd, self.sandbox.as_ref())?;
        let runs = self.models_of(&spec, Some(id)).1;
        let h = launch_process(self.host.as_ref(), cmd, &spec, Dialect::Codex)?;
        let again = Again::Resume {
            id: id.to_string(),
            note,
        };
        let note = self.foreign_note(&spec);
        Ok(Named::wrap(
            mason_adapter_api::Warned::wrap(EffortRetry::wrap(self, &spec, again, h, moved), note),
            runs,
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
            .map(|id| crate::hosted::attach_as(h, id, &spec, Dialect::Codex)))
    }
}

/// What a failure message says about the provider, in the terms the shared
/// classifier knows: a status code, and a reset time spelled `resets <when>`.
fn failure(msg: &str) -> ResultInfo {
    let low = msg.to_lowercase();
    let status = if low.contains("usage limit") || low.contains("rate limit") || low.contains("429")
    {
        Some(429)
    } else if low.contains("stream disconnected")
        || low.contains("overloaded")
        || low.contains("service unavailable")
    {
        Some(503)
    } else {
        // `unexpected status 502 Bad Gateway`
        low.split_once("status ")
            .and_then(|(_, r)| r.get(..3))
            .and_then(|n| n.parse::<u32>().ok())
            .filter(|n| (400..600).contains(n))
    };
    // An environment fault of the host: neither the agent nor the owner can answer it, so the
    // message says so and the step ends as a crash, never a question.
    if low.contains(SYMLINK_REFUSAL) {
        return ResultInfo {
            is_error: true,
            text: format!(
                "environment failure, not answerable by the owner or the agent (fix the host: \
                 the worktree path must have no symlink): {msg}"
            ),
            api_error_status: None,
        };
    }
    let text = match low.split_once("try again at ") {
        Some((_, when)) => format!("{msg} · resets {}", when.trim_end_matches('.')),
        None => msg.to_string(),
    };
    ResultInfo {
        is_error: true,
        text,
        api_error_status: status,
    }
}

/// The host's local offset from UTC in minutes (`date +%z`); `None` when it cannot be read.
fn host_offset_min() -> Option<i32> {
    let out = std::process::Command::new("/bin/date")
        .arg("+%z")
        .output()
        .ok()?;
    let t = String::from_utf8(out.stdout).ok()?;
    let t = t.trim();
    if t.len() != 5 || !t.is_ascii() {
        return None;
    }
    let sign = match &t[..1] {
        "-" => -1,
        "+" => 1,
        _ => return None,
    };
    Some(sign * (t[1..3].parse::<i32>().ok()? * 60 + t[3..5].parse::<i32>().ok()?))
}

/// The reset time a usage-limit message names (`... or try again at Dec 18th, 2026 8:20 PM.`)
/// as epoch seconds. The time is the host's local time at `offset_min` from UTC. With no year,
/// the next occurrence after `now_s`; with no date at all (`try again at 10:12 PM.`), see
/// [`reset_at_clock`]. Anything unreadable, in the past, or over 35 days ahead gives `None`.
fn reset_from_message(msg: &str, now_s: u64, offset_min: i32) -> Option<u64> {
    let low = msg.to_lowercase();
    let (_, rest) = low.rsplit_once("try again at ")?;
    let rest = rest.trim().trim_end_matches('.').trim();
    let toks: Vec<&str> = rest.split_whitespace().collect();
    if toks.first()?.starts_with(|c: char| c.is_ascii_digit()) {
        let (hour, min) = clock_of(&toks)?;
        return reset_at_clock(hour, min, now_s, offset_min);
    }
    let month_name = toks.first()?.trim_end_matches('.');
    let months = [
        "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
    ];
    let month = months
        .iter()
        .position(|m| month_name.len() >= 3 && month_name.starts_with(m))? as i64
        + 1;
    let day_tok = toks.get(1)?.trim_end_matches(',');
    let digits: String = day_tok.chars().take_while(char::is_ascii_digit).collect();
    let suffix = &day_tok[digits.len()..];
    if !matches!(suffix, "" | "st" | "nd" | "rd" | "th") {
        return None;
    }
    let day: i64 = digits.parse().ok()?;
    let mut i = 2;
    let mut year: Option<i64> = None;
    if let Some(t) = toks.get(i) {
        if !t.contains(':') {
            let y = t.trim_end_matches(',');
            if y.len() != 4 {
                return None;
            }
            year = Some(y.parse().ok()?);
            i += 1;
        }
    }
    let (hour, min) = clock_of(toks.get(i..)?)?;
    if !(1..=31).contains(&day) {
        return None;
    }
    let at = |y: i64| -> Option<u64> {
        let yy = if month <= 2 { y - 1 } else { y };
        let era = yy.div_euclid(400);
        let yoe = yy.rem_euclid(400);
        let doy = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + day - 1;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        let days = era * 146097 + doe - 719468;
        let secs = days * 86400 + hour * 3600 + min * 60 - i64::from(offset_min) * 60;
        u64::try_from(secs).ok()
    };
    let when = match year {
        Some(y) => at(y)?,
        None => {
            let now_year = 1970 + (now_s / 31_556_952) as i64;
            [now_year - 1, now_year, now_year + 1]
                .into_iter()
                .filter_map(at)
                .find(|&t| t > now_s)?
        }
    };
    (when > now_s && when - now_s <= 35 * 86400).then_some(when)
}

/// `8:20 PM`, `8:20pm` or `20:20` as (hour, minute); `toks` must hold the time and nothing else.
fn clock_of(toks: &[&str]) -> Option<(i64, i64)> {
    let (clock, mer) = match toks {
        [clock] => (*clock, None),
        [clock, mer] => (*clock, Some(*mer)),
        _ => return None,
    };
    let (h, m) = clock.split_once(':')?;
    let mm: String = m.chars().take_while(char::is_ascii_digit).collect();
    let suffix = &m[mm.len()..];
    let mer = mer.or((!suffix.is_empty()).then_some(suffix));
    let mut hour: i64 = h.parse().ok()?;
    let min: i64 = mm.parse().ok()?;
    match mer {
        Some("am") | Some("pm") => {
            if !(1..=12).contains(&hour) {
                return None;
            }
            hour %= 12;
            if mer == Some("pm") {
                hour += 12;
            }
        }
        None => {}
        Some(_) => return None,
    }
    (hour <= 23 && min <= 59).then_some((hour, min))
}

/// How long after a reset named by a time alone the message still means that reset.
const JUST_RESET_S: u64 = 600;

/// The next occurrence after `now_s` of a local time named with no date. A time at most
/// [`JUST_RESET_S`] in the past is the reset that has just come, not tomorrow's: `None`, so the
/// ordinary retry applies (ADR 4264).
fn reset_at_clock(hour: i64, min: i64, now_s: u64, offset_min: i32) -> Option<u64> {
    const DAY: i64 = 86_400;
    let now = i64::try_from(now_s).ok()?;
    let target = hour * 3600 + min * 60 - i64::from(offset_min) * 60;
    let ahead = match (target - now).rem_euclid(DAY) {
        0 => DAY,
        s => s,
    };
    let ago = u64::try_from(DAY - ahead).ok()?;
    if ago <= JUST_RESET_S {
        return None;
    }
    u64::try_from(now + ahead).ok()
}

/// A limit message: the session file's reading when there is one (the window the CLI says is
/// full), otherwise only that work was refused and the text it came with (ADR 0043). The
/// message is kept as the reason when the file names none.
fn limit_snapshot(st: &mut ParseState, msg: &str) -> Option<AgentEvent> {
    let now_s = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    limit_snapshot_at(st, msg, now_s, host_offset_min())
}

/// [`limit_snapshot`] with the clock and the host's UTC offset (minutes; `None`: unreadable, so
/// a time in the message stays unknown) passed in.
fn limit_snapshot_at(
    st: &mut ParseState,
    msg: &str,
    now_s: u64,
    offset_min: Option<i32>,
) -> Option<AgentEvent> {
    if failure(msg).api_error_status != Some(429) {
        return None;
    }
    let mut snap = session_snapshot(st).unwrap_or_else(|| UsageSnapshot {
        session_id: st.session_id.clone(),
        ..Default::default()
    });
    if snap.blocked.is_none() {
        let until = offset_min.and_then(|o| reset_from_message(msg, now_s, o));
        snap.blocked = Some(Blocked {
            why: BlockedWhy::Unreported(clip(msg, 300)),
            until,
        });
    }
    if st.usage.as_ref() == Some(&snap) {
        return None;
    }
    st.usage = Some(snap.clone());
    Some(AgentEvent::Usage(snap))
}

/// `CODEX_HOME` from an environment list, when it names one.
pub(crate) fn home_from(env: &[(String, String)]) -> Option<PathBuf> {
    env.iter()
        .find(|(k, v)| k == "CODEX_HOME" && !v.is_empty())
        .map(|(_, v)| PathBuf::from(v))
}

fn default_home() -> Option<PathBuf> {
    std::env::var_os("CODEX_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".codex")))
}

/// Subdirectory names of `dir`, newest (largest) first; day, month and year names sort by date.
fn subdirs_desc(dir: &std::path::Path) -> Vec<PathBuf> {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return vec![];
    };
    let mut v: Vec<PathBuf> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    v.sort();
    v.reverse();
    v
}

/// The session file of a thread: the name ending `-<thread_id>.jsonl`, newest days first.
fn session_file(sessions: &std::path::Path, thread: &str) -> Option<PathBuf> {
    let suffix = format!("-{thread}.jsonl");
    for y in subdirs_desc(sessions) {
        for m in subdirs_desc(&y) {
            for d in subdirs_desc(&m) {
                let Ok(rd) = std::fs::read_dir(&d) else {
                    continue;
                };
                for e in rd.flatten() {
                    if e.file_name().to_string_lossy().ends_with(&suffix) {
                        return Some(e.path());
                    }
                }
            }
        }
    }
    None
}

/// The newest session file by name (names start with their timestamp), newest day first.
fn newest_session(sessions: &std::path::Path) -> Option<PathBuf> {
    for y in subdirs_desc(sessions) {
        for m in subdirs_desc(&y) {
            for d in subdirs_desc(&m) {
                let Ok(rd) = std::fs::read_dir(&d) else {
                    continue;
                };
                let mut names: Vec<PathBuf> = rd
                    .flatten()
                    .map(|e| e.path())
                    .filter(|p| p.extension().is_some_and(|x| x == "jsonl"))
                    .collect();
                names.sort();
                if let Some(f) = names.pop() {
                    return Some(f);
                }
            }
        }
    }
    None
}

fn window_of(w: &Value) -> Option<(Window, Option<u64>)> {
    let mins = w["window_minutes"].as_u64()?;
    let (id, label) = match mins {
        300 => ("five_hour".to_string(), "5-hour".to_string()),
        10080 => ("seven_day".to_string(), "Weekly".to_string()),
        m => (format!("w{m}"), format!("{m}-minute")),
    };
    let resets = w["resets_at"].as_u64();
    Some((
        Window {
            id,
            label,
            length_secs: Some(mins * 60),
            utilization: w["used_percent"].as_f64().map(|p| p / 100.0),
            resets_at: resets,
            state: WindowState::Ok,
        },
        resets,
    ))
}

/// Epoch seconds of an RFC 3339 UTC timestamp like `2026-12-12T22:33:11.447Z`.
fn epoch_of(ts: &str) -> Option<u64> {
    let (date, time) = ts.split_once('T')?;
    let mut d = date.split('-').map(|x| x.parse::<i64>().ok());
    let (y, m, day) = (d.next()??, d.next()??, d.next()??);
    let mut t = time.trim_end_matches('Z').split(':');
    let h = t.next()?.parse::<u64>().ok()?;
    let mi = t.next()?.parse::<u64>().ok()?;
    let sec = t.next()?.split('.').next()?.parse::<u64>().ok()?;
    // Days from civil (Hinnant).
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    u64::try_from(days)
        .ok()
        .map(|d| d * 86400 + h * 3600 + mi * 60 + sec)
}

/// The last `token_count` reading in a session file as a snapshot. A file that cannot be read
/// or holds none gives `None`.
fn last_snapshot(file: &std::path::Path, thread: Option<&str>) -> Option<UsageSnapshot> {
    let text = std::fs::read_to_string(file).ok()?;
    let ev = text.lines().rev().find_map(|l| {
        let v: Value = serde_json::from_str(l).ok()?;
        (v["type"] == "event_msg"
            && v["payload"]["type"] == "token_count"
            && v["payload"]["rate_limits"].is_object())
        .then_some(v)
    })?;
    let rl = &ev["payload"]["rate_limits"];
    let mut snap = UsageSnapshot {
        observed_at: ev["timestamp"].as_str().and_then(epoch_of),
        session_id: thread.map(String::from),
        ..Default::default()
    };
    let blocked = rl["rate_limit_reached_type"].as_str().is_some();
    // The window at 100% is the one reached; none at 100%: the primary.
    let full = ["primary", "secondary"]
        .into_iter()
        .find(|s| rl[*s]["used_percent"].as_f64().is_some_and(|p| p >= 100.0))
        .unwrap_or("primary");
    for slot in ["primary", "secondary"] {
        let Some((mut w, resets)) = window_of(&rl[slot]) else {
            continue;
        };
        if blocked && slot == full {
            w.state = WindowState::Blocked;
            snap.blocked = Some(Blocked {
                why: BlockedWhy::Window(w.id.clone()),
                until: resets,
            });
        }
        snap.windows.push(w);
    }
    (!snap.windows.is_empty()).then_some(snap)
}

/// The usage reading for the stream's thread from its session file, when there is one and it
/// differs from the last one sent. Never an error.
fn session_snapshot(st: &ParseState) -> Option<UsageSnapshot> {
    let thread = st.session_id.clone()?;
    let home = st.codex_home.clone().or_else(default_home)?;
    let file = session_file(&home.join("sessions"), &thread)?;
    last_snapshot(&file, Some(&thread))
}

fn session_usage(st: &mut ParseState) -> Option<AgentEvent> {
    let snap = session_snapshot(st)?;
    if st.usage.as_ref() == Some(&snap) {
        return None;
    }
    st.usage = Some(snap.clone());
    Some(AgentEvent::Usage(snap))
}

/// Parse one `codex exec --json` line. Unknown or malformed lines yield nothing.
pub fn parse_line(line: &str, st: &mut ParseState) -> Vec<AgentEvent> {
    let Ok(v) = serde_json::from_str::<Value>(line) else {
        return vec![];
    };
    let mut out = vec![];
    match v["type"].as_str() {
        Some("thread.started") => {
            st.session_id = v["thread_id"].as_str().map(String::from);
        }
        Some("item.completed") => {
            let item = &v["item"];
            match item["type"].as_str() {
                Some("agent_message") => {
                    if let Some(t) = item["text"].as_str() {
                        out.push(AgentEvent::Text(t.to_string()));
                    }
                }
                Some("mcp_tool_call") => {
                    let name = format!(
                        "mcp__{}__{}",
                        item["server"].as_str().unwrap_or("?"),
                        item["tool"].as_str().unwrap_or("?")
                    );
                    out.push(AgentEvent::ToolCall {
                        name: name.clone(),
                        summary: format!("Using {}", item["tool"].as_str().unwrap_or("?")),
                    });
                    // A failed call (task 2273): its error's message, or the status alone.
                    if item["status"].as_str() == Some("failed") {
                        let text = item["error"]["message"]
                            .as_str()
                            .or(item["error"].as_str())
                            .unwrap_or("failed");
                        out.push(crate::tool_error::event(&name, None, None, text));
                    }
                }
                Some("command_execution") => {
                    let cmd = item["command"].as_str().unwrap_or("");
                    out.push(AgentEvent::ToolCall {
                        name: "command".into(),
                        summary: clip(&format!("Running {cmd}"), 200),
                    });
                    if st.refusal.is_none() {
                        st.refusal =
                            host_refusal_in(item["aggregated_output"].as_str().unwrap_or(""));
                    }
                    let exit = item["exit_code"].as_i64();
                    if exit.is_some_and(|n| n != 0)
                        || matches!(item["status"].as_str(), Some("failed" | "declined"))
                    {
                        out.push(crate::tool_error::event(
                            "command",
                            Some(cmd),
                            exit,
                            item["aggregated_output"].as_str().unwrap_or(""),
                        ));
                    }
                }
                Some("file_change") => out.push(AgentEvent::ToolCall {
                    name: "file_change".into(),
                    summary: "Editing files".into(),
                }),
                _ => {}
            }
        }
        Some("turn.completed") => {
            let u = &v["usage"];
            // Codex reports tokens and no cost: cost stays unreported, never zero.
            let report = TokenReport {
                // Codex's `input_tokens` includes the cached part.
                input: crate::claude::input_without_cache(
                    num(u, "input_tokens"),
                    num(u, "cached_input_tokens"),
                ),
                output: num(u, "output_tokens"),
                cache_read: num(u, "cached_input_tokens"),
                cache_create: None,
                cost_usd: None,
            };
            // The live figure arrives with the turn: Codex reports nothing before.
            st.add_turn(&report);
            out.push(AgentEvent::Tokens(report));
            out.extend(session_usage(st));
            // A reconnect that worked leaves an earlier bare `error` behind: the
            // turn finishing is what counts.
            st.result = Some(ResultInfo {
                is_error: false,
                text: String::new(),
                api_error_status: None,
            });
        }
        Some("turn.failed") => {
            let m = v["error"]["message"].as_str().unwrap_or("the turn failed");
            st.result = Some(failure(m));
            out.extend(limit_snapshot(st, m));
        }
        // `turn.failed` follows with the same message and wins; this covers a
        // stream that ends after the bare error.
        Some("error") if st.result.is_none() => {
            let m = v["message"].as_str().unwrap_or("error");
            st.result = Some(failure(m));
            out.extend(limit_snapshot(st, m));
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
            "{}/fixtures/codex/{name}",
            env!("CARGO_MANIFEST_DIR")
        ))
        .unwrap();
        let mut st = ParseState::new(Dialect::Codex);
        let ev = text
            .lines()
            .flat_map(|l| crate::claude::parse_line(l, &mut st))
            .collect();
        (ev, st)
    }

    const LIMIT_MSG: &str =
        "You've hit your usage limit. Upgrade to Pro, or try again at Dec 18th, 2026 8:20 PM.";
    const NOW: u64 = 1797379200; // 2026-12-16 00:00 UTC

    #[test]
    fn a_usage_limit_message_gives_its_reset_as_an_epoch() {
        assert_eq!(reset_from_message(LIMIT_MSG, NOW, -300), Some(1797643200));
    }

    #[test]
    fn a_reset_without_a_year_takes_the_next_occurrence() {
        let m = "limit. try again at Dec 18 8:20 PM.";
        assert_eq!(reset_from_message(m, NOW, -300), Some(1797643200));
        // Jan 2 is next year: 17 days on from Dec 16 is in range, the next Dec 18 is not.
        let m = "limit. try again at Jan 2nd 9:00 AM.";
        assert_eq!(reset_from_message(m, NOW, 0), Some(1798880400));
    }

    #[test]
    fn a_reset_in_24_hour_form_is_read() {
        let m = "limit. try again at Dec 18th, 2026 20:20.";
        assert_eq!(reset_from_message(m, NOW, -300), Some(1797643200));
        let m = "limit. try again at Dec 18th, 2026 12:00 AM.";
        assert_eq!(reset_from_message(m, NOW, 0), Some(1797552000));
    }

    #[test]
    fn a_reset_given_as_a_time_alone_is_its_next_occurrence() {
        // Word for word, at 19:41 on 2026-12-28, five hours behind UTC.
        let m = "You’ve hit your usage limit. Upgrade to Pro (https://chatgpt.com/explore/pro), \
                 visit https://chatgpt.com/settings/usage to purchase more credits or try again \
                 at 10:12 PM.";
        let at_1941 = 1798504860;
        let reset = 1798513920; // 22:12 that evening
        assert_eq!(reset_from_message(m, at_1941, -300), Some(reset));
        // After midnight, the same words mean that day's evening.
        let at_0030 = at_1941 + 4 * 3600 + 49 * 60;
        assert_eq!(reset_from_message(m, at_0030, -300), Some(reset + 86_400));
        // And a time after midnight, read before it, is the next day's.
        assert_eq!(
            reset_from_message("try again at 1:05 AM.", at_1941, -300),
            Some(at_1941 + 5 * 3600 + 24 * 60)
        );
        for m in [
            "try again at 22:12.",
            "try again at 10:12pm.",
            "try again at 10:12 pm",
        ] {
            assert_eq!(reset_from_message(m, at_1941, -300), Some(reset), "{m}");
        }
    }

    #[test]
    fn a_time_alone_just_past_is_the_reset_that_has_come() {
        let m = "try again at 10:12 PM.";
        let reset = 1798513920; // 2026-12-28 22:12, five hours behind UTC
        for past in [0, 60, 600] {
            assert_eq!(reset_from_message(m, reset + past, -300), None, "{past}");
        }
        assert_eq!(
            reset_from_message(m, reset + 660, -300),
            Some(reset + 86_400)
        );
        // Also across midnight: 23:58 read at 00:03.
        let at_0003 = reset + 3600 + 51 * 60;
        assert_eq!(
            reset_from_message("try again at 11:58 PM.", at_0003, -300),
            None
        );
    }

    #[test]
    fn an_unreadable_reset_stays_unknown() {
        for m in [
            "limit reached",
            "try again at soon.",
            "try again at Foo 18th, 2026 8:20 PM.",
            "try again at Dec 18th, 2026 8:20 PM later.",
            "try again at Dec 18th, 2026 25:20.",
            "try again at Dec 99th 8:20 PM.",
            "try again at Dec 18th, 2026 13:20 PM.",
            "try again at 13:20 PM.",
            "try again at 24:00.",
            "try again at 10 PM.",
            "try again at 10:12 PM later.",
            "try again at 10:12 UTC.",
        ] {
            assert_eq!(reset_from_message(m, NOW, 0), None, "{m}");
        }
    }

    #[test]
    fn a_reset_in_the_past_or_over_35_days_out_is_ignored() {
        assert_eq!(
            reset_from_message("try again at Dec 10th, 2026 8:20 PM.", NOW, 0),
            None
        );
        assert_eq!(
            reset_from_message("try again at Feb 1st, 2027 8:20 PM.", NOW, 0),
            None
        );
    }

    #[test]
    fn a_limit_with_no_blocked_window_in_the_file_still_gets_the_message_reset() {
        let mut st = ParseState::new(Dialect::Codex);
        st.codex_home = Some(tmp("nolimit"));
        let Some(AgentEvent::Usage(u)) = limit_snapshot_at(&mut st, LIMIT_MSG, NOW, Some(-300))
        else {
            panic!("no usage event");
        };
        let b = u.blocked.unwrap();
        assert_eq!(b.until, Some(1797643200));
        assert!(matches!(b.why, BlockedWhy::Unreported(_)));
        // An unreadable host offset leaves the time unknown.
        let mut st = ParseState::new(Dialect::Codex);
        st.codex_home = Some(tmp("nolimit2"));
        let Some(AgentEvent::Usage(u)) = limit_snapshot_at(&mut st, LIMIT_MSG, NOW, None) else {
            panic!("no usage event");
        };
        assert_eq!(u.blocked.unwrap().until, None);
    }

    #[test]
    fn an_owner_chats_access_maps_to_the_sandbox() {
        use mason_adapter_api::{Access, SessionSpec};
        let a = CodexAdapter::new("codex", "mcp", "state");
        let sandbox = |step: StepKind, access: Option<Access>| {
            let mut sp = SessionSpec::new(step, "hi", "/tmp");
            sp.access = access;
            let c = a.build_command(&sp, None).unwrap();
            let at = c.args.iter().position(|x| x == "-s").unwrap();
            c.args[at + 1].clone()
        };
        assert_eq!(sandbox(StepKind::Chat, Some(Access::ReadOnly)), "read-only");
        assert_eq!(
            sandbox(StepKind::Chat, Some(Access::Write)),
            "workspace-write"
        );
        // No choice: the step kind decides, as before.
        assert_eq!(sandbox(StepKind::Chat, None), "workspace-write");
        assert_eq!(sandbox(StepKind::Review, None), "read-only");
        assert!(a.capabilities().read_only_mode);
    }

    #[test]
    fn codex_gives_no_text_deltas_and_says_so() {
        // `item.updated` on an agent message is not read as text: its `exec --json` stream, as
        // captured in the fixtures, carries each message once, in `item.completed`.
        for f in ["plain.jsonl", "tool_run.jsonl"] {
            let (ev, _) = parse(f);
            assert!(
                !ev.iter().any(|e| matches!(e, AgentEvent::TextDelta(_))),
                "{f}"
            );
            assert!(ev.iter().any(|e| matches!(e, AgentEvent::Text(_))), "{f}");
        }
        let mut st = ParseState::new(Dialect::Codex);
        let updated =
            r#"{"type":"item.updated","item":{"id":"item_0","type":"agent_message","text":"par"}}"#;
        assert!(crate::claude::parse_line(updated, &mut st).is_empty());
        let a = CodexAdapter::new("codex", "mcp", "state");
        assert!(!a.capabilities().text_deltas);
    }

    #[test]
    fn a_codex_figure_is_live_only_at_turn_completed_and_has_no_cost() {
        let text = std::fs::read_to_string(format!(
            "{}/fixtures/codex/plain.jsonl",
            env!("CARGO_MANIFEST_DIR")
        ))
        .unwrap();
        let mut st = ParseState::new(Dialect::Codex);
        let mut lives = vec![];
        for l in text.lines() {
            let before = lives.len();
            crate::claude::parse_line(l, &mut st);
            if let Some(t) = st.take_live() {
                assert!(
                    l.contains("turn.completed"),
                    "live before the turn ended: {l}"
                );
                lives.push(t);
            }
            assert!(lives.len() >= before);
        }
        assert_eq!(lives.len(), 1);
        assert!(lives[0].output.is_some() && lives[0].cost_usd.is_none());
    }

    #[test]
    fn a_plain_run_has_text_tokens_and_no_cost() {
        let (ev, st) = parse("plain.jsonl");
        assert_eq!(st.session_id.as_deref(), Some("0199-codex-thread-1"));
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

    fn tokens_of(lines: &[&str]) -> (Vec<TokenReport>, ParseState) {
        let mut st = ParseState::new(Dialect::Codex);
        let mut reports = vec![];
        for l in lines {
            for e in crate::claude::parse_line(l, &mut st) {
                if let AgentEvent::Tokens(t) = e {
                    reports.push(t);
                }
            }
        }
        (reports, st)
    }

    #[test]
    fn a_stream_without_cached_tokens_keeps_input_as_reported() {
        let (r, _) = tokens_of(&[
            r#"{"type":"turn.completed","usage":{"input_tokens":50,"output_tokens":3}}"#,
        ]);
        assert_eq!((r[0].input, r[0].cache_read), (Some(50), None));
    }

    #[test]
    fn turns_add_up_the_corrected_figures() {
        let (r, st) = tokens_of(&[
            r#"{"type":"turn.completed","usage":{"input_tokens":120,"cached_input_tokens":100,"output_tokens":4}}"#,
            r#"{"type":"turn.completed","usage":{"input_tokens":300,"cached_input_tokens":250,"output_tokens":6}}"#,
        ]);
        assert_eq!(r[0].input, Some(20));
        assert_eq!(r[1].input, Some(50));
        let mut st = st;
        let live = st.take_live().unwrap();
        assert_eq!(
            (live.input, live.output, live.cache_read),
            (Some(70), Some(10), Some(350))
        );
    }

    #[test]
    fn a_tool_run_reports_command_and_mcp_calls() {
        let (ev, st) = parse("tool_run.jsonl");
        let names: Vec<&str> = ev
            .iter()
            .filter_map(|e| match e {
                AgentEvent::ToolCall { name, .. } => Some(name.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(names, ["command", "mcp__mason__submit_plan"]);
        assert_eq!(final_outcome(&st, true, Some(0), ""), Outcome::Accepted);
    }

    #[test]
    fn failed_codex_calls_are_tool_errors() {
        // The real capture: three refused submit_plan calls.
        let (ev, _) = parse("real_approval_refused.jsonl");
        let errs: Vec<&AgentEvent> = ev
            .iter()
            .filter(|e| matches!(e, AgentEvent::ToolError { .. }))
            .collect();
        assert_eq!(errs.len(), 3);
        assert_eq!(
            errs[0],
            &AgentEvent::ToolError {
                tool: "mcp__mason__submit_plan".into(),
                command: String::new(),
                exit: None,
                line: "MCP tool call requires approval, but approval policy is never".into(),
            }
        );
        // A good command is none; a command that exits 4 is one, with its program.
        let mut st = ParseState::new(Dialect::Codex);
        let good = r#"{"type":"item.completed","item":{"id":"i1","type":"command_execution","command":"/bin/bash -lc 'cat a'","aggregated_output":"a\n","exit_code":0,"status":"completed"}}"#;
        let bad = r#"{"type":"item.completed","item":{"id":"i2","type":"command_execution","command":"/bin/bash -lc 'gh pr view 3'","aggregated_output":"You are not logged into any GitHub hosts.\n","exit_code":4,"status":"failed"}}"#;
        assert!(!crate::claude::parse_line(good, &mut st)
            .iter()
            .any(|e| matches!(e, AgentEvent::ToolError { .. })));
        let ev = crate::claude::parse_line(bad, &mut st);
        assert!(
            ev.contains(&AgentEvent::ToolError {
                tool: "command".into(),
                command: "gh".into(),
                exit: Some(4),
                line: "You are not logged into any GitHub hosts.".into(),
            }),
            "{ev:?}"
        );
    }

    #[test]
    fn a_real_capture_parses_its_tool_calls_and_thread() {
        // codex-cli 0.175.0, before the mason server's tools were pre-approved: each of the
        // three turns called submit_plan once and the CLI refused it.
        let (ev, st) = parse("real_approval_refused.jsonl");
        let submits = ev
            .iter()
            .filter(|e| matches!(e, AgentEvent::ToolCall { name, .. } if name == "mcp__mason__submit_plan"))
            .count();
        assert_eq!(submits, 3);
        assert_eq!(
            st.session_id.as_deref(),
            Some("01a25d2b-e07d-7c62-a50f-47bfbc1c5b01")
        );
    }

    #[test]
    fn a_usage_limit_is_a_hold_with_a_reset_time() {
        let (_, st) = parse("usage_limit.jsonl");
        assert_eq!(
            final_outcome(&st, false, Some(1), ""),
            Outcome::UsageLimit {
                resets_at: Some("3:00 pm".into())
            }
        );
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
    fn no_result_at_all_is_a_crash() {
        let st = ParseState::new(Dialect::Codex);
        assert!(matches!(
            final_outcome(&st, false, Some(139), "segfault"),
            Outcome::Crash { .. }
        ));
    }

    #[test]
    fn junk_lines_are_ignored() {
        let mut st = ParseState::new(Dialect::Codex);
        assert!(crate::claude::parse_line("not json", &mut st).is_empty());
        assert!(crate::claude::parse_line("{\"type\":\"turn.started\"}", &mut st).is_empty());
    }

    fn spec(step: StepKind) -> SessionSpec {
        let mut s = SessionSpec::new(step, "do it", "/work");
        s.model = Some("gpt-5-codex".into());
        s.effort = Some("high".into());
        s
    }

    fn adapter() -> CodexAdapter {
        let mut a = CodexAdapter::new("codex", "/bin/mason-mcp", "/state");
        a.parent_env = Some(vec![
            ("PATH".into(), "/usr/bin".into()),
            ("OPENAI_API_KEY".into(), "k".into()),
            ("ANTHROPIC_API_KEY".into(), "no".into()),
            ("GITHUB_TOKEN".into(), "no".into()),
            // No catalogue unless a test makes one: never the machine's own.
            ("CODEX_HOME".into(), "/nonexistent/codex-home".into()),
        ]);
        a
    }

    #[test]
    fn a_claude_model_name_never_reaches_the_codex_cli() {
        for m in ["opus", "sonnet", "haiku", "claude-opus-4-1"] {
            let mut sp = spec(StepKind::Develop);
            sp.model = Some(m.into());
            let c = adapter().build_command(&sp, None).unwrap();
            assert!(!c.args.iter().any(|a| a == "-m"), "{m}: {:?}", c.args);
            let note = adapter().foreign_note(&sp).unwrap();
            assert!(note.contains(m) && note.contains("claude"), "{note}");
        }
        let sp = spec(StepKind::Develop);
        let c = adapter().build_command(&sp, None).unwrap();
        assert!(c.args.join(" ").contains("-m gpt-5-codex"));
        assert!(adapter().foreign_note(&sp).is_none());
    }

    #[test]
    fn the_command_is_sandboxed_by_step_and_never_asks() {
        let c = adapter()
            .build_command(&spec(StepKind::Explore), None)
            .unwrap();
        let a = c.args.join(" ");
        assert!(a.starts_with("exec --json -C /work -s read-only"), "{a}");
        assert!(a.contains("approval_policy=\"never\""));
        assert!(a.contains("-m gpt-5-codex"));
        assert!(a.contains("model_reasoning_effort=\"high\""));
        assert!(a.contains("mcp_servers.mason.command=\"/bin/mason-mcp\""));
        assert!(a.contains("mcp_servers.mason.default_tools_approval_mode=\"approve\""));
        assert!(a.contains("MASON_STEP_KIND=\"explore\""));
        assert!(a.ends_with(" -"));
        assert!(c.stdin.ends_with("do it"));
        let d = adapter()
            .build_command(&spec(StepKind::Develop), None)
            .unwrap();
        assert!(d.args.join(" ").contains("-s workspace-write"));
    }

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("mason-codex-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::canonicalize(&d).unwrap()
    }

    fn args_of(dir: &std::path::Path, step: StepKind) -> (Vec<String>, PathBuf) {
        let sp = SessionSpec::new(step, "do it", dir);
        let c = adapter().build_command(&sp, None).unwrap();
        (c.args, c.cwd)
    }

    // Unix-only: the fixture makes a symlink with std::os::unix.
    #[cfg(unix)]
    #[test]
    fn the_workdir_is_resolved_and_a_linked_worktrees_git_dirs_are_writable() {
        let root = tmp("linked");
        let main = root.join("main");
        let gitdir = main.join(".git/worktrees/x");
        std::fs::create_dir_all(&gitdir).unwrap();
        std::fs::write(gitdir.join("commondir"), "../..\n").unwrap();
        let real = root.join("real");
        std::fs::create_dir_all(&real).unwrap();
        std::fs::write(real.join(".git"), format!("gitdir: {}\n", gitdir.display())).unwrap();
        let link = root.join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let via = link.clone();

        let (args, cwd) = args_of(&via, StepKind::Develop);
        assert_eq!(cwd, real);
        let at = args.iter().position(|a| a == "-C").unwrap();
        assert_eq!(args[at + 1], real.display().to_string());
        let adds: Vec<&String> = args
            .iter()
            .enumerate()
            .filter(|(_, a)| *a == "--add-dir")
            .map(|(i, _)| &args[i + 1])
            .collect();
        let want_git = std::fs::canonicalize(&gitdir)
            .unwrap()
            .display()
            .to_string();
        let want_common = std::fs::canonicalize(main.join(".git"))
            .unwrap()
            .display()
            .to_string();
        assert_eq!(adds, vec![&want_git, &want_common]);

        let (ro, _) = args_of(&via, StepKind::Explore);
        assert!(!ro.iter().any(|a| a == "--add-dir"), "{ro:?}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_plain_checkout_adds_no_directory() {
        let root = tmp("plain");
        std::fs::create_dir_all(root.join(".git")).unwrap();
        let (args, cwd) = args_of(&root, StepKind::Develop);
        assert_eq!(cwd, root);
        assert!(!args.iter().any(|a| a == "--add-dir"), "{args:?}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_symlinked_root_refusal_is_an_environment_failure() {
        let mut st = ParseState::new(Dialect::Codex);
        let line = r#"{"type":"turn.failed","error":{"message":"writable root /a/b contains symlink component /a; symlinked writable roots are not supported"}}"#;
        crate::claude::parse_line(line, &mut st);
        match final_outcome(&st, false, Some(1), "") {
            Outcome::Crash { detail } => {
                assert!(detail.contains("environment failure"), "{detail}")
            }
            o => panic!("{o:?}"),
        }
    }

    const REFUSAL_STDERR: &str = "2026-12-11T10:00:00Z  INFO noise\n2026-12-11T10:00:01Z ERROR codex_core::tools::router: error=exec_command failed: writable root /a/b contains symlink component /a; symlinked writable roots are not supported\n";

    fn completed_turn() -> ParseState {
        let mut st = ParseState::new(Dialect::Codex);
        for l in [
            r#"{"type":"thread.started","thread_id":"t1"}"#,
            r#"{"type":"turn.completed","usage":{"input_tokens":1,"output_tokens":1}}"#,
        ] {
            crate::claude::parse_line(l, &mut st);
        }
        st
    }

    fn host_refusal_detail(o: Outcome) -> String {
        match o {
            Outcome::HostRefusal { detail } => detail,
            o => panic!("not a host refusal: {o:?}"),
        }
    }

    #[test]
    fn a_stderr_refusal_on_a_completed_turn_is_a_host_refusal() {
        let mut st = completed_turn();
        st.refusal = host_refusal_in(REFUSAL_STDERR);
        for accepted in [false, true] {
            let d = host_refusal_detail(final_outcome(&st, accepted, Some(0), ""));
            assert!(d.contains(SYMLINK_REFUSAL), "{d}");
            assert!(d.contains("no symlink component"), "{d}");
        }
        // The refusal in the stderr text handed to the decision works too.
        let st = completed_turn();
        host_refusal_detail(final_outcome(&st, true, Some(0), REFUSAL_STDERR));
    }

    #[test]
    fn a_refusal_in_command_output_is_a_host_refusal() {
        let mut st = completed_turn();
        let line = serde_json::json!({"type":"item.completed","item":{"type":"command_execution",
            "command":"ls","status":"failed","exit_code":1,
            "aggregated_output":"exec_command failed: symlinked writable roots are not supported\n"}})
        .to_string();
        crate::claude::parse_line(&line, &mut st);
        host_refusal_detail(final_outcome(&st, false, Some(0), ""));
    }

    #[test]
    fn other_stderr_lines_keep_the_old_outcome() {
        let st = completed_turn();
        assert!(!matches!(
            final_outcome(&st, true, Some(0), "WARN something else\n"),
            Outcome::HostRefusal { .. }
        ));
        assert!(host_refusal_in("WARN something else").is_none());
    }

    #[test]
    fn resume_continues_the_thread_with_the_note_alone() {
        let c = adapter()
            .build_command(&spec(StepKind::Develop), Some(("thr-9", "carry on")))
            .unwrap();
        let a = c.args.join(" ");
        assert!(a.ends_with("resume thr-9 -"), "{a}");
        assert_eq!(c.stdin, "carry on");
    }

    #[test]
    fn only_the_providers_variables_get_through() {
        let c = adapter()
            .build_command(&spec(StepKind::Explore), None)
            .unwrap();
        let has = |k: &str| c.env.iter().any(|(e, _)| e == k);
        assert!(has("PATH") && has("OPENAI_API_KEY"));
        assert!(!has("ANTHROPIC_API_KEY") && !has("GITHUB_TOKEN"));
    }

    const THREAD: &str = "01a26c61-0000-7000-8000-000000000001";

    /// A CODEX_HOME holding one session file with these lines.
    fn home_with(name: &str, lines: &[String]) -> PathBuf {
        let home = tmp(name);
        let d = home.join("sessions/2026/12/12");
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(
            d.join(format!("rollout-2026-12-12T22-33-10-{THREAD}.jsonl")),
            lines.join("\n"),
        )
        .unwrap();
        home
    }

    fn rollout(rl: &str) -> String {
        format!(
            r#"{{"timestamp":"2026-12-12T22:33:11.447Z","type":"event_msg","payload":{{"type":"token_count","rate_limits":{rl}}}}}"#
        )
    }

    /// The stream fixture parsed with this home; the usage events and the final state.
    fn run_stream(home: Option<PathBuf>) -> (Vec<UsageSnapshot>, ParseState) {
        let text = std::fs::read_to_string(format!(
            "{}/fixtures/codex/real_session_stream.jsonl",
            env!("CARGO_MANIFEST_DIR")
        ))
        .unwrap();
        let mut st = ParseState::new(Dialect::Codex);
        st.codex_home = home;
        let mut snaps = vec![];
        for l in text.lines() {
            for e in crate::claude::parse_line(l, &mut st) {
                if let AgentEvent::Usage(u) = e {
                    snaps.push(u);
                }
            }
        }
        (snaps, st)
    }

    #[test]
    fn a_weekly_only_session_reading_gives_one_seven_day_window() {
        let home = tmp("real");
        let d = home.join("sessions/2026/12/12");
        std::fs::create_dir_all(&d).unwrap();
        std::fs::copy(
            format!(
                "{}/fixtures/codex/real_session_rollout.jsonl",
                env!("CARGO_MANIFEST_DIR")
            ),
            d.join(format!("rollout-2026-12-12T22-33-10-{THREAD}.jsonl")),
        )
        .unwrap();
        let (snaps, _) = run_stream(Some(home.clone()));
        assert_eq!(snaps.len(), 1);
        let s = &snaps[0];
        assert_eq!(s.windows.len(), 1);
        let w = s.window("seven_day").unwrap();
        assert_eq!(w.utilization, Some(0.01));
        assert_eq!(w.resets_at, Some(1797654039));
        assert_eq!(w.length_secs, Some(7 * 86400));
        assert_eq!(s.session_id.as_deref(), Some(THREAD));
        assert_eq!(s.observed_at, Some(1797114791));
        assert!(s.blocked.is_none());
        // The idle probe reads the same file.
        let mut a = adapter();
        a.parent_env = Some(vec![("CODEX_HOME".into(), home.display().to_string())]);
        let p = a.probe_usage(BillingKind::Subscription).unwrap().unwrap();
        assert_eq!(p.window("seven_day").unwrap().utilization, Some(0.01));
        assert_eq!(p.observed_at, Some(1797114791));
        assert!(a.probe_usage(BillingKind::Api).unwrap().is_none());
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn two_windows_map_by_length_not_slot() {
        let rl = r#"{"primary":{"used_percent":40.0,"window_minutes":300,"resets_at":1000},"secondary":{"used_percent":7.5,"window_minutes":10080,"resets_at":2000},"rate_limit_reached_type":null}"#;
        let home = home_with("two", &[rollout(rl)]);
        let (snaps, _) = run_stream(Some(home.clone()));
        let s = &snaps[0];
        assert_eq!(s.window("five_hour").unwrap().utilization, Some(0.4));
        assert_eq!(s.window("seven_day").unwrap().resets_at, Some(2000));
        let rl = r#"{"primary":{"used_percent":3.0,"window_minutes":60,"resets_at":5}}"#;
        let h2 = home_with("odd", &[rollout(rl)]);
        let (snaps, _) = run_stream(Some(h2.clone()));
        assert_eq!(snaps[0].window("w60").unwrap().label, "60-minute");
        let _ = std::fs::remove_dir_all(&home);
        let _ = std::fs::remove_dir_all(&h2);
    }

    #[test]
    fn a_reached_limit_blocks_its_window_until_its_reset() {
        let rl = r#"{"primary":{"used_percent":100.0,"window_minutes":10080,"resets_at":1797654039},"secondary":null,"rate_limit_reached_type":"primary"}"#;
        let home = home_with("blocked", &[rollout(rl)]);
        let (snaps, _) = run_stream(Some(home.clone()));
        let s = &snaps[0];
        assert_eq!(s.window("seven_day").unwrap().state, WindowState::Blocked);
        let b = s.blocked.as_ref().unwrap();
        assert_eq!(b.why, BlockedWhy::Window("seven_day".into()));
        assert_eq!(b.until, Some(1797654039));
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn a_missing_or_bad_session_file_gives_no_usage_and_keeps_the_outcome() {
        let empty = tmp("none");
        let junk = home_with("junk", &["not json".to_string(), "{".to_string()]);
        for home in [Some(empty.clone()), Some(junk.clone())] {
            let (snaps, st) = run_stream(home);
            assert!(snaps.is_empty());
            assert_eq!(final_outcome(&st, true, Some(0), ""), Outcome::Accepted);
        }
        let mut a = adapter();
        a.parent_env = Some(vec![("CODEX_HOME".into(), empty.display().to_string())]);
        assert!(a.probe_usage(BillingKind::Subscription).unwrap().is_none());
        let _ = std::fs::remove_dir_all(&empty);
        let _ = std::fs::remove_dir_all(&junk);
    }

    const MINIMAL_400: &str = "unexpected status 400 Bad Request: Unsupported value: 'minimal' is not supported with the 'gpt-6.2-sol' model. Supported values are: 'low', 'medium', 'high', 'xhigh', and 'max'.";

    #[test]
    fn the_static_efforts_include_ultra_and_not_minimal() {
        assert_eq!(
            EFFORT_LEVELS,
            ["low", "medium", "high", "xhigh", "max", "ultra"]
        );
        let a = adapter();
        assert!(a.catalogue().is_none());
        let e = a.capabilities().effort_levels;
        assert!(e.iter().any(|e| e == "ultra") && !e.iter().any(|e| e == "minimal"));
    }

    const CATALOGUE: &str = include_str!("../fixtures/codex/models_cache.json");

    /// An adapter whose account home holds the fixture catalogue.
    fn with_catalogue() -> (tempfile::TempDir, CodexAdapter) {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("models_cache.json"), CATALOGUE).unwrap();
        let mut a = adapter();
        a.parent_env = Some(vec![("CODEX_HOME".into(), d.path().display().to_string())]);
        (d, a)
    }

    #[test]
    fn the_catalogue_lists_offered_models_in_priority_order() {
        let (_d, a) = with_catalogue();
        let caps = a.capabilities();
        assert_eq!(caps.models, ["gpt-6.3-astra", "gpt-6.2-sol", "gpt-6-luna"]);
        assert_eq!(caps.model_efforts.len(), 4);
        assert_eq!(caps.effort_levels.last().map(String::as_str), Some("ultra"));
        let luna = caps.model_efforts.iter().find(|m| m.slug == "gpt-6-luna");
        let luna = luna.unwrap();
        assert_eq!(luna.display_name, "GPT-6-Luna");
        assert_eq!(luna.default_effort.as_deref(), Some("medium"));
        assert!(!luna.efforts.iter().any(|e| e == "ultra"));
    }

    #[test]
    fn a_hidden_model_is_known_but_not_offered() {
        let (_d, a) = with_catalogue();
        let caps = a.capabilities();
        let h = caps
            .model_efforts
            .iter()
            .find(|m| m.slug == "gpt-reserve")
            .unwrap();
        assert!(!h.offered);
        assert!(!caps.models.iter().any(|m| m == "gpt-reserve"));
        let mut sp = spec(StepKind::Develop);
        sp.model = Some("gpt-reserve".into());
        assert!(a.foreign_note(&sp).is_none());
        let c = a.build_command(&sp, None).unwrap();
        assert!(c.args.join(" ").contains("-m gpt-reserve"));
    }

    #[test]
    fn an_effort_the_model_lacks_moves_to_the_nearest_it_has_before_launch() {
        let (_d, a) = with_catalogue();
        let mut sp = spec(StepKind::Develop);
        sp.model = Some("gpt-6-luna".into());
        sp.effort = Some("ultra".into());
        let c = a.build_command(&sp, None).unwrap();
        assert!(c.args.join(" ").contains("model_reasoning_effort=\"max\""));
        let (moved, ev) = a.settle_effort(sp.clone());
        assert_eq!(moved.effort.as_deref(), Some("max"));
        assert!(matches!(
            ev,
            Some(AgentEvent::EffortRetry { ref asked, ref used, .. }) if asked == "ultra" && used == "max"
        ));
        // A model that has it keeps it; no model named means the first offered one.
        sp.model = Some("gpt-6.2-sol".into());
        assert!(a.settle_effort(sp.clone()).1.is_none());
        sp.model = None;
        let c = a.build_command(&sp, None).unwrap();
        assert!(c
            .args
            .join(" ")
            .contains("model_reasoning_effort=\"ultra\""));
    }

    #[test]
    fn without_a_catalogue_the_static_efforts_stand() {
        let a = adapter();
        let caps = a.capabilities();
        assert!(caps.models.is_empty() && caps.model_efforts.is_empty());
        assert_eq!(caps.effort_levels, EFFORT_LEVELS.map(String::from).to_vec());
        let mut sp = spec(StepKind::Develop);
        sp.effort = Some("ultra".into());
        let c = a.build_command(&sp, None).unwrap();
        assert!(c
            .args
            .join(" ")
            .contains("model_reasoning_effort=\"ultra\""));
        // An unreadable file is no catalogue either.
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("models_cache.json"), "{not json").unwrap();
        let mut b = adapter();
        b.parent_env = Some(vec![("CODEX_HOME".into(), d.path().display().to_string())]);
        assert!(b.catalogue().is_none());
    }

    #[test]
    fn a_model_the_catalogue_does_not_list_is_dropped_with_a_note() {
        let (_d, a) = with_catalogue();
        let mut sp = spec(StepKind::Develop);
        sp.model = Some("gpt-typo".into());
        let note = a.foreign_note(&sp).unwrap();
        assert!(
            note.contains("gpt-typo") && note.contains("does not list"),
            "{note}"
        );
        let c = a.build_command(&sp, None).unwrap();
        // The typo never reaches the CLI; the catalogue's first runs instead.
        assert!(!c.args.iter().any(|x| x == "gpt-typo"), "{:?}", c.args);
        assert!(
            c.args.join(" ").contains("-m gpt-6.3-astra"),
            "{:?}",
            c.args
        );
        // Without a catalogue only the family rule applies.
        assert!(adapter().foreign_note(&sp).is_none());
    }

    #[test]
    fn a_refused_effort_moves_to_the_nearest_supported_one() {
        assert_eq!(
            refused_effort_fallback(MINIMAL_400, "minimal").as_deref(),
            Some("low")
        );
        // Equally near on both sides: the stronger.
        let m = "Unsupported value: 'medium' is not supported. Supported values are: 'low' and 'high'. param reasoning.effort";
        assert_eq!(
            refused_effort_fallback(m, "medium").as_deref(),
            Some("high")
        );
        // Not an effort refusal.
        assert_eq!(
            refused_effort_fallback("status 400 Bad Request: bad tool", "low"),
            None
        );
        let other = "Unsupported value: 'x' is not supported with the model. Supported values are: 'a', 'b'.";
        assert_eq!(refused_effort_fallback(other, "low"), None);
    }

    #[test]
    fn a_subscription_lists_its_windows_and_an_api_account_none() {
        let a = adapter();
        let m = a.usage_model(BillingKind::Subscription);
        let ids: Vec<&str> = m.windows.iter().map(|w| w.id.as_str()).collect();
        assert_eq!(ids, ["seven_day", "five_hour"]);
        assert!(m.utilization && !m.overage && !m.spend);
        assert!(a.usage_model(BillingKind::Api).windows.is_empty());
    }

    /// The `developer_instructions` argument, when there is one.
    fn instruction(c: &AgentCommand) -> Option<&str> {
        c.args
            .iter()
            .find_map(|a| a.strip_prefix("developer_instructions="))
    }

    /// Whether the command tells the session to sign as `name`.
    fn names(c: &AgentCommand, name: &str) -> bool {
        let line = format!("`Co-Authored-By: {name} <noreply@openai.com>`");
        instruction(c).is_some_and(|t| t.contains(&line))
    }

    fn model_arg(c: &AgentCommand) -> Option<&str> {
        let at = c.args.iter().position(|a| a == "-m")?;
        c.args.get(at + 1).map(String::as_str)
    }

    #[test]
    fn a_writing_session_is_told_to_name_its_chosen_model() {
        let (_d, a) = with_catalogue();
        let mut sp = spec(StepKind::Develop);
        sp.model = Some("gpt-6-luna".into());
        for resume in [None, Some(("thr-9", "carry on"))] {
            let c = a.build_command(&sp, resume).unwrap();
            assert_eq!(model_arg(&c), Some("gpt-6-luna"));
            assert!(names(&c, "GPT-6-Luna"), "{:?}", c.args);
        }
        // Without a catalogue the slug is the name.
        sp.model = Some("gpt-5-codex".into());
        let c = adapter().build_command(&sp, None).unwrap();
        assert!(names(&c, "gpt-5-codex"), "{:?}", c.args);
    }

    #[test]
    fn with_no_model_the_catalogues_first_is_passed_and_named() {
        let (_d, a) = with_catalogue();
        for model in [None, Some("opus")] {
            for step in [StepKind::Develop, StepKind::Explore] {
                let mut sp = spec(step);
                sp.model = model.map(String::from);
                let c = a.build_command(&sp, None).unwrap();
                assert_eq!(model_arg(&c), Some("gpt-6.3-astra"), "{model:?}");
                assert_eq!(names(&c, "GPT-6.3-Astra"), step == StepKind::Develop);
                assert_eq!(a.foreign_note(&sp).is_some(), model.is_some());
            }
        }
    }

    #[test]
    fn a_resume_names_the_threads_own_model() {
        let (d, a) = with_catalogue();
        let day = d.path().join("sessions/2026/12/12");
        std::fs::create_dir_all(&day).unwrap();
        let turn = |m: &str| format!(r#"{{"type":"turn_context","payload":{{"model":"{m}"}}}}"#);
        std::fs::write(
            day.join(format!("rollout-2026-12-12T22-33-10-{THREAD}.jsonl")),
            [turn("gpt-6.2-sol"), turn("gpt-6-luna"), "junk".into()].join("\n"),
        )
        .unwrap();
        let mut sp = spec(StepKind::Develop);
        sp.model = None;
        let c = a.build_command(&sp, Some((THREAD, "carry on"))).unwrap();
        assert!(names(&c, "GPT-6-Luna"), "{:?}", c.args);
        assert_eq!(model_arg(&c), None);
        assert_eq!(c.stdin, "carry on");
    }

    #[test]
    fn an_unknown_model_is_named_codex() {
        let mut sp = spec(StepKind::Develop);
        sp.model = None;
        for resume in [None, Some((THREAD, "carry on"))] {
            let c = adapter().build_command(&sp, resume).unwrap();
            assert!(names(&c, "Codex"), "{:?}", c.args);
            assert_eq!(model_arg(&c), None);
        }
    }

    #[test]
    fn a_read_only_session_gets_no_commit_instruction() {
        let c = adapter()
            .build_command(&spec(StepKind::Explore), None)
            .unwrap();
        assert_eq!(instruction(&c), None, "{:?}", c.args);
    }

    #[test]
    fn an_account_credit_wins_and_a_project_may_turn_it_off() {
        let mut a = adapter();
        let credit = Credit::parse("Qwen4 <noreply@qwen.ai>").unwrap();
        a.signing = Signing::As(credit);
        for resume in [None, Some((THREAD, "carry on"))] {
            let c = a.build_command(&spec(StepKind::Develop), resume).unwrap();
            let said = instruction(&c).unwrap();
            assert!(
                said.contains("`Co-Authored-By: Qwen4 <noreply@qwen.ai>`"),
                "{said}"
            );
        }
        let c = a.build_command(&spec(StepKind::Explore), None).unwrap();
        assert_eq!(instruction(&c), None, "{:?}", c.args);
        a.signing = Signing::Off;
        let c = a.build_command(&spec(StepKind::Develop), None).unwrap();
        assert_eq!(instruction(&c), None, "{:?}", c.args);
    }
}
