// SPDX-License-Identifier: GPL-3.0-or-later

//! A real-account smoke test of one adapter (task 1633), behind `mason provider test` and the
//! per-adapter ignored cargo tests: a scratch git repository, one explore session through the
//! real MCP bridge, and a report of what worked. Never run by the automatic suite or a step.

use crate::claude::{parse_line, Dialect, ParseState, RECORD_STREAM_ENV};
use crate::runner::{FailReason, HoldReason, RunnerConfig, StepEnd, StepReport, StepRunner};
use mason_adapter_api::contract::{ContractHandle, NoChecks};
use mason_adapter_api::{AgentAdapter, AgentEvent, SessionSpec, StepKind};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// The prompt: a one-file repository and a plan with one item.
pub const PROMPT: &str = "Smoke test. This repository has one file, hello.txt. Read it, then call \
    submit_plan with a plan of exactly one item: add a file goodbye.txt that contains the word \
    goodbye. Do not change any file.";

pub struct Options {
    pub dialect: Dialect,
    /// Extra environment for the CLI (a fake's script, a proxy).
    pub env: Vec<(String, String)>,
    pub model: Option<String>,
    /// The reasoning effort to ask for (`None`: the CLI's own).
    pub effort: Option<String>,
    pub deadline: Duration,
    /// Keep the scratch repository and say where it is.
    pub keep: bool,
    /// Write the scrubbed raw stream to `<dir>/<adapter>/real_*.jsonl`.
    pub record: Option<PathBuf>,
}

impl Options {
    pub fn new(dialect: Dialect) -> Self {
        Options {
            dialect,
            env: vec![],
            model: None,
            effort: None,
            deadline: Duration::from_secs(300),
            keep: false,
            record: None,
        }
    }
}

/// One line of the report.
#[derive(Clone, Debug, PartialEq)]
pub struct Check {
    pub name: &'static str,
    /// `None`: could not be told (an earlier step failed).
    pub ok: Option<bool>,
    pub detail: String,
}

#[derive(Clone, Debug)]
pub struct Report {
    pub adapter: String,
    pub checks: Vec<Check>,
    /// Event counts by kind, from the raw stream.
    pub events: BTreeMap<&'static str, u32>,
    pub tokens: String,
    pub usage: String,
    pub elapsed: Duration,
    /// What to do about each failure.
    pub advice: Vec<String>,
    pub accepted: bool,
    /// Efforts the provider refused and the adapter replaced: `(asked, used)`.
    pub effort_refused: Vec<(String, String)>,
    /// How the session ended, as the runner saw it.
    pub end: StepEnd,
    pub scratch: Option<PathBuf>,
    pub recorded: Option<PathBuf>,
}

impl Report {
    pub fn render(&self) -> String {
        let mut s = format!("provider test: {} adapter\n", self.adapter);
        for c in &self.checks {
            let mark = match c.ok {
                Some(true) => "ok  ",
                Some(false) => "FAIL",
                None => "?   ",
            };
            s.push_str(&format!("  {mark} {}: {}\n", c.name, c.detail));
        }
        s.push_str(&format!("  tokens: {}\n", self.tokens));
        s.push_str(&format!("  usage snapshot: {}\n", self.usage));
        s.push_str(&format!("  time: {:.1}s\n", self.elapsed.as_secs_f64()));
        if let Some(p) = &self.scratch {
            s.push_str(&format!("  scratch repository kept: {}\n", p.display()));
        }
        if let Some(p) = &self.recorded {
            s.push_str(&format!("  recorded: {}\n", p.display()));
        }
        for a in &self.advice {
            s.push_str(&format!("what to do: {a}\n"));
        }
        s.push_str(if self.accepted {
            "result: PASS (submit_plan accepted)\n"
        } else {
            "result: FAIL\n"
        });
        s
    }
}

/// The adapter's registered name (and its fixtures directory and CLI), by dialect.
pub fn dialect_name(d: Dialect) -> &'static str {
    match d {
        Dialect::Claude => "claude",
        Dialect::Codex => "codex",
        Dialect::Antigravity => "agy",
        Dialect::Opencode => "opencode",
        Dialect::Copilot => "copilot",
    }
}

pub fn event_kind(e: &AgentEvent) -> &'static str {
    match e {
        AgentEvent::Text(_) => "text",
        AgentEvent::TextDelta(_) => "text_delta",
        AgentEvent::ToolCall { .. } => "tool_call",
        AgentEvent::FileEdit { .. } => "file_edit",
        AgentEvent::Denied { .. } => "denied",
        AgentEvent::ToolError { .. } => "tool_error",
        AgentEvent::Plan { .. } => "plan",
        AgentEvent::Skill { .. } => "skill",
        AgentEvent::Tokens(_) => "tokens",
        AgentEvent::Model(_) => "model",
        AgentEvent::Usage(_) => "usage",
        AgentEvent::ApiRetry { .. } => "api_retry",
        AgentEvent::Context { .. } => "context",
        AgentEvent::CacheTurn { .. } | AgentEvent::ReplayedCacheTurn { .. } => "cache_turn",
        AgentEvent::Compacted { .. } => "compacted",
        AgentEvent::EffortRetry { .. } => "effort_retry",
        AgentEvent::Warning(_) => "warning",
        AgentEvent::Finished(_) => "finished",
    }
}

/// Count what the parser makes of a raw stream, kind by kind.
pub fn count_events(raw: &str, dialect: Dialect) -> BTreeMap<&'static str, u32> {
    let mut st = ParseState::new(dialect);
    let mut m = BTreeMap::new();
    for line in raw.lines() {
        for e in parse_line(line, &mut st) {
            *m.entry(event_kind(&e)).or_insert(0) += 1;
        }
    }
    m
}

pub(crate) fn scratch_repo(base: &Path) -> std::io::Result<(PathBuf, PathBuf)> {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    let root = base.join(format!("mason-ptest-{}-{nanos}", std::process::id()));
    let work = root.join("repo");
    std::fs::create_dir_all(&work)?;
    std::fs::write(work.join("hello.txt"), "hello\n")?;
    let git = |args: &[&str]| {
        let _ = std::process::Command::new("git")
            .args(args)
            .current_dir(&work)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    };
    git(&["init", "-q"]);
    git(&["config", "user.email", "smoke@example.com"]);
    git(&["config", "user.name", "Smoke"]);
    git(&["add", "."]);
    git(&["commit", "-q", "-m", "init"]);
    Ok((root, work))
}

/// What a step's end says about each thing the test checks, and what to do.
struct Verdict {
    cli_found: Check,
    logged_in: Check,
    mcp: Check,
    submitted: Check,
    advice: Vec<String>,
}

fn verdict(adapter: &str, r: &StepReport, events: u32) -> Verdict {
    let unknown = |name| Check {
        name,
        ok: None,
        detail: "not reached".into(),
    };
    let mut v = Verdict {
        cli_found: Check {
            name: "CLI found",
            ok: Some(true),
            detail: format!("the {adapter} CLI started"),
        },
        logged_in: unknown("logged in"),
        mcp: unknown("MCP tools"),
        submitted: Check {
            name: "submit_plan accepted",
            ok: Some(false),
            detail: "no".into(),
        },
        advice: vec![],
    };
    if let StepEnd::Failed(FailReason::Crash { detail }) = &r.end {
        if events == 0 && (detail.contains("Spawn(") || detail.contains("NotFound")) {
            v.cli_found = Check {
                name: "CLI found",
                ok: Some(false),
                detail: detail.clone(),
            };
            v.submitted.detail = "the CLI did not start".into();
            v.advice.push(format!(
                "install the {adapter} CLI, or give its path (`--bin PATH`, or set `{adapter}_bin` in a project that uses the account)"
            ));
            return v;
        }
    }
    let held_out = |v: &mut Verdict, why: String, advice: String| {
        v.logged_in = Check {
            name: "logged in",
            ok: Some(true),
            detail: "the provider accepted the session".into(),
        };
        v.submitted.detail = why;
        v.advice.push(advice);
    };
    match &r.end {
        StepEnd::Hold(HoldReason::NotLoggedIn { detail }) => {
            v.logged_in = Check {
                name: "logged in",
                ok: Some(false),
                detail: detail.clone(),
            };
            v.submitted.detail = "the CLI is not logged in".into();
            v.advice.push(format!(
                "log the {adapter} CLI in as the account's user on this Mac (run `{adapter}` once, or its login command), then run the test again"
            ));
            return v;
        }
        StepEnd::Hold(HoldReason::UsageLimit { resets_at }) => held_out(
            &mut v,
            "the account's usage limit is reached".into(),
            format!(
                "wait for the limit to reset{}, raise the plan's limit, or allow overage",
                resets_at
                    .as_deref()
                    .map(|t| format!(" ({t})"))
                    .unwrap_or_default()
            ),
        ),
        StepEnd::Hold(HoldReason::ProviderDown { detail }) => held_out(
            &mut v,
            format!("the provider is unavailable: {detail}"),
            "the provider or the network is down: try again later".into(),
        ),
        StepEnd::Failed(FailReason::Timeout) => held_out(
            &mut v,
            "timed out".into(),
            "give the session longer with `--deadline SECS`, or check the account is not being throttled".into(),
        ),
        StepEnd::Failed(FailReason::Crash { detail }) => held_out(
            &mut v,
            format!("the CLI failed: {detail}"),
            "read the CLI's own error above; run it by hand once to see it".into(),
        ),
        StepEnd::Failed(FailReason::NoResult { .. }) if r.tool_calls.is_empty() => {
            v.logged_in = Check {
                name: "logged in",
                ok: Some(true),
                detail: "the provider accepted the session".into(),
            };
            v.mcp = Check {
                name: "MCP tools",
                ok: Some(false),
                detail: "the agent made no MCP tool call".into(),
            };
            v.submitted.detail = "no tool was ever called".into();
            v.advice.push(format!(
                "the {adapter} CLI did not reach MASON's MCP bridge: check that `mason-mcp` sits next to `mason`, and that the CLI's MCP support is on"
            ));
            return v;
        }
        StepEnd::Failed(FailReason::NoResult { nudges }) => held_out(
            &mut v,
            format!("the turn ended {nudges} time(s) with no submission"),
            "the model reached the bridge but never called submit_plan: try a stronger model with `--model`".into(),
        ),
        StepEnd::Accepted { tool, .. } if tool == "submit_plan" => {
            v.submitted = Check {
                name: "submit_plan accepted",
                ok: Some(true),
                detail: "yes".into(),
            };
        }
        other => held_out(
            &mut v,
            format!("ended as {other:?}"),
            "the session did not end in a plan".into(),
        ),
    }
    if !r.tool_calls.is_empty() {
        v.logged_in = Check {
            name: "logged in",
            ok: Some(true),
            detail: "the provider accepted the session".into(),
        };
        v.mcp = Check {
            name: "MCP tools",
            ok: Some(true),
            detail: format!("reached the bridge: {}", r.tool_calls.join(", ")),
        };
    }
    v
}

fn tokens_text(r: &StepReport) -> String {
    let t = &r.tokens;
    if t.invocations_reporting == 0 {
        return "not reported".into();
    }
    let n = |x: Option<u64>| x.map_or("-".to_string(), |v| v.to_string());
    format!(
        "input {}, output {}, cache read {}, cache write {}, cost {}",
        n(t.input),
        n(t.output),
        n(t.cache_read),
        n(t.cache_create),
        t.cost_usd
            .map_or("not reported".to_string(), |c| format!("${c:.4}"))
    )
}

fn usage_text(r: &StepReport) -> String {
    match &r.usage {
        None => "none".into(),
        Some(u) => format!(
            "{} window(s){}",
            u.windows.len(),
            u.blocked.as_ref().map(|_| ", blocked").unwrap_or_default()
        ),
    }
}

/// Run one smoke session of `adapter` and report. `scratch_base` is where the scratch
/// repository goes (a short path: a socket lives in it).
pub fn run(
    adapter: &dyn AgentAdapter,
    opts: &Options,
    scratch_base: &Path,
) -> Result<Report, String> {
    let (root, work) =
        scratch_repo(scratch_base).map_err(|e| format!("scratch repository: {e}"))?;
    let raw_file = root.join("stream.jsonl");
    let contract = ContractHandle::new(StepKind::Explore, Box::new(NoChecks));
    contract
        .serve(&root.join("c.sock"))
        .map_err(|e| format!("contract socket: {e}"))?;
    let mut spec = SessionSpec::new(StepKind::Explore, PROMPT, &work);
    spec.model = opts.model.clone();
    spec.effort = opts.effort.clone();
    spec.deadline = Some(opts.deadline);
    spec.env = opts.env.clone();
    spec.env
        .push((RECORD_STREAM_ENV.into(), raw_file.display().to_string()));
    spec.run_key = Some("provider-test".into());
    let began = Instant::now();
    let r = StepRunner::new(adapter, RunnerConfig::default()).run(spec, &contract);
    let elapsed = began.elapsed();
    let raw = std::fs::read_to_string(&raw_file).unwrap_or_default();
    let events = count_events(&raw, opts.dialect);
    let total: u32 = events.values().sum();
    let name = dialect_name(opts.dialect);
    let v = verdict(name, &r, total);
    let accepted = v.submitted.ok == Some(true);
    let retried: Vec<String> = r
        .effort_retries
        .iter()
        .map(|(a, u, _)| format!("{a} refused, ran at {u}"))
        .collect();
    let mut checks = vec![v.cli_found, v.logged_in, v.mcp];
    checks.push(Check {
        name: "events parsed",
        ok: Some(total > 0),
        detail: if events.is_empty() {
            "none".into()
        } else {
            events
                .iter()
                .map(|(k, n)| format!("{k} {n}"))
                .collect::<Vec<_>>()
                .join(", ")
        },
    });
    checks.push(v.submitted);
    let mut advice = v.advice;
    if !retried.is_empty() {
        advice.push(format!(
            "the provider refused the configured effort ({}): change it in the tier mapping (providers/<name>.toml)",
            retried.join("; ")
        ));
    }
    if total == 0 && advice.is_empty() {
        advice.push("the CLI printed nothing the adapter understands: run it by hand".into());
    }

    let mut recorded = None;
    if let Some(dir) = &opts.record {
        if !raw.trim().is_empty() {
            let kind = match &r.end {
                StepEnd::Accepted { .. } => "explore",
                StepEnd::Hold(HoldReason::NotLoggedIn { .. }) => "not_logged_in",
                StepEnd::Hold(HoldReason::UsageLimit { .. }) => "usage_limit",
                StepEnd::Hold(HoldReason::ProviderDown { .. }) => "provider_down",
                _ => "no_submission",
            };
            let out_dir = dir.join(name);
            std::fs::create_dir_all(&out_dir).map_err(|e| format!("{}: {e}", out_dir.display()))?;
            let mut path = out_dir.join(format!("real_{kind}.jsonl"));
            let mut n = 1;
            while path.exists() {
                n += 1;
                path = out_dir.join(format!("real_{kind}_{n}.jsonl"));
            }
            let map = crate::scrub::path_map(&[(&work, "/work"), (&root, "/tmp/scratch")]);
            let mut text = crate::scrub::scrub(&raw, &map);
            if !text.ends_with('\n') {
                text.push('\n');
            }
            std::fs::write(&path, text).map_err(|e| format!("{}: {e}", path.display()))?;
            recorded = Some(path);
        }
    }
    let kept = opts.keep.then(|| root.clone());
    if !opts.keep {
        let _ = std::fs::remove_dir_all(&root);
    }
    Ok(Report {
        adapter: name.into(),
        checks,
        events,
        tokens: tokens_text(&r),
        usage: usage_text(&r),
        elapsed,
        advice,
        accepted,
        effort_refused: r
            .effort_retries
            .iter()
            .map(|(a, u, _)| (a.clone(), u.clone()))
            .collect(),
        end: r.end.clone(),
        scratch: kept,
        recorded,
    })
}
