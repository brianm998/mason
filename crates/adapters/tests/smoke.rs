// SPDX-License-Identifier: GPL-3.0-or-later

//! `mason provider test`'s engine against the stand-in CLIs: success, not logged in, MCP
//! missing, no submission, no CLI, and the recording. No network, no real provider.

#![cfg(unix)]

use mason_adapter_api::conformance::valid_plan;
use mason_adapter_api::{netguard, AgentAdapter};
use mason_adapters::claude::{ClaudeAdapter, Dialect};
use mason_adapters::codex::CodexAdapter;
use mason_adapters::smoke::{run, Options, Report};
use serde_json::json;

mod common;

struct Rig {
    dir: tempfile::TempDir,
}

impl Rig {
    fn new() -> Self {
        netguard::enable_test_mode();
        Rig {
            dir: common::short_tempdir().unwrap(),
        }
    }

    fn script(&self, turn: serde_json::Value) -> String {
        let p = self.dir.path().join(format!("s{}.json", rand_suffix()));
        std::fs::write(&p, json!({"turns": [turn]}).to_string()).unwrap();
        p.display().to_string()
    }

    fn claude(&self, bin: &str) -> Box<dyn AgentAdapter> {
        let mut a = ClaudeAdapter::new(
            bin,
            env!("CARGO_BIN_EXE_mason-mcp"),
            self.dir.path().join("state"),
        );
        a.parent_env = Some(vec![(
            "PATH".into(),
            std::env::var("PATH").unwrap_or_default(),
        )]);
        Box::new(a)
    }

    fn codex(&self) -> Box<dyn AgentAdapter> {
        let mut a = CodexAdapter::new(
            env!("CARGO_BIN_EXE_fake-codex"),
            env!("CARGO_BIN_EXE_mason-mcp"),
            self.dir.path().join("state"),
        );
        a.parent_env = Some(vec![
            ("PATH".into(), std::env::var("PATH").unwrap_or_default()),
            // Never the machine's `~/.codex`.
            (
                "CODEX_HOME".into(),
                self.dir.path().join("codex-home").display().to_string(),
            ),
        ]);
        Box::new(a)
    }

    fn go(&self, a: &dyn AgentAdapter, dialect: Dialect, key: &str, script: &str) -> Report {
        let mut o = Options::new(dialect);
        o.env = vec![
            (key.into(), script.into()),
            ("ANTHROPIC_BASE_URL".into(), "http://127.0.0.1:9".into()),
            ("OPENAI_BASE_URL".into(), "http://127.0.0.1:9".into()),
        ];
        o.deadline = std::time::Duration::from_secs(60);
        run(a, &o, self.dir.path()).unwrap()
    }
}

fn rand_suffix() -> u128 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(0);
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos()
        + u128::from(N.fetch_add(1, Ordering::SeqCst))
}

fn check<'a>(r: &'a Report, name: &str) -> &'a mason_adapters::smoke::Check {
    r.checks.iter().find(|c| c.name == name).unwrap()
}

fn plan_turn() -> serde_json::Value {
    json!([{"call": {"tool": "submit_plan", "args": valid_plan()}}])
}

#[test]
fn claude_success_reports_every_check_and_passes() {
    let rig = Rig::new();
    let a = rig.claude(env!("CARGO_BIN_EXE_fake-claude"));
    let r = rig.go(
        a.as_ref(),
        Dialect::Claude,
        "FAKE_CLAUDE_SCRIPT",
        &rig.script(plan_turn()),
    );
    assert!(r.accepted, "{}", r.render());
    for n in [
        "CLI found",
        "logged in",
        "MCP tools",
        "events parsed",
        "submit_plan accepted",
    ] {
        assert_eq!(check(&r, n).ok, Some(true), "{n}: {}", r.render());
    }
    assert!(
        r.events.get("tool_call").copied().unwrap_or(0) >= 1,
        "{:?}",
        r.events
    );
    assert!(r.render().contains("result: PASS"));
    assert!(r.advice.is_empty());
    assert!(r.scratch.is_none());
}

#[test]
fn codex_success_passes() {
    let rig = Rig::new();
    let a = rig.codex();
    let r = rig.go(
        a.as_ref(),
        Dialect::Codex,
        "FAKE_CODEX_SCRIPT",
        &rig.script(plan_turn()),
    );
    assert!(r.accepted, "{}", r.render());
    assert_eq!(check(&r, "events parsed").ok, Some(true), "{}", r.render());
}

#[test]
fn not_logged_in_says_to_log_in() {
    let rig = Rig::new();
    let fx = format!(
        "{}/fixtures/claude/synthetic_not_logged_in.jsonl",
        env!("CARGO_MANIFEST_DIR")
    );
    let a = rig.claude(env!("CARGO_BIN_EXE_fake-claude"));
    let r = rig.go(
        a.as_ref(),
        Dialect::Claude,
        "FAKE_CLAUDE_SCRIPT",
        &rig.script(json!([{"replay": fx}])),
    );
    assert!(!r.accepted);
    assert_eq!(check(&r, "logged in").ok, Some(false), "{}", r.render());
    assert!(
        r.advice.iter().any(|a| a.contains("log the claude CLI in")),
        "{:?}",
        r.advice
    );
}

#[test]
fn a_session_that_never_reaches_the_bridge_says_mcp_is_missing() {
    let rig = Rig::new();
    let a = rig.claude(env!("CARGO_BIN_EXE_fake-claude"));
    let r = rig.go(
        a.as_ref(),
        Dialect::Claude,
        "FAKE_CLAUDE_SCRIPT",
        &rig.script(json!([{"say": "no tools for me"}])),
    );
    assert!(!r.accepted);
    assert_eq!(check(&r, "MCP tools").ok, Some(false), "{}", r.render());
    assert!(
        r.advice.iter().any(|a| a.contains("MCP bridge")),
        "{:?}",
        r.advice
    );
}

#[test]
fn reaching_the_bridge_without_submitting_says_no_submission() {
    let rig = Rig::new();
    let a = rig.claude(env!("CARGO_BIN_EXE_fake-claude"));
    let turn = json!([{"call": {"tool": "report_progress",
        "args": mason_adapter_api::conformance::progress_calls()[0].clone()}}]);
    let r = rig.go(
        a.as_ref(),
        Dialect::Claude,
        "FAKE_CLAUDE_SCRIPT",
        &rig.script(turn),
    );
    assert!(!r.accepted);
    assert_eq!(check(&r, "MCP tools").ok, Some(true), "{}", r.render());
    assert_eq!(check(&r, "submit_plan accepted").ok, Some(false));
    assert!(
        r.advice
            .iter()
            .any(|a| a.contains("never called submit_plan")),
        "{:?}",
        r.advice
    );
}

#[test]
fn a_missing_cli_says_to_install_it() {
    let rig = Rig::new();
    let a = rig.claude("/nonexistent/claude-for-1633");
    let r = rig.go(a.as_ref(), Dialect::Claude, "FAKE_CLAUDE_SCRIPT", "");
    assert!(!r.accepted);
    assert_eq!(check(&r, "CLI found").ok, Some(false), "{}", r.render());
    assert!(
        r.advice
            .iter()
            .any(|a| a.contains("install the claude CLI")),
        "{:?}",
        r.advice
    );
}

#[test]
fn record_writes_the_scrubbed_stream_and_keep_leaves_the_scratch_repository() {
    let rig = Rig::new();
    let a = rig.claude(env!("CARGO_BIN_EXE_fake-claude"));
    let secret = ["sk", "-ant-api03-", "0123456789abcdefABCDEF"].concat();
    let turn = json!([{"say": format!("cwd is /Users/someone/git/x and key {secret}")},
        {"call": {"tool": "submit_plan", "args": valid_plan()}}]);
    let mut o = Options::new(Dialect::Claude);
    o.env = vec![
        ("FAKE_CLAUDE_SCRIPT".into(), rig.script(turn)),
        ("ANTHROPIC_BASE_URL".into(), "http://127.0.0.1:9".into()),
    ];
    o.keep = true;
    let rec = rig.dir.path().join("rec");
    o.record = Some(rec.clone());
    let r = run(a.as_ref(), &o, rig.dir.path()).unwrap();
    assert!(r.accepted, "{}", r.render());
    let scratch = r.scratch.clone().unwrap();
    assert!(scratch.join("repo/hello.txt").exists());
    assert!(!scratch.join("repo/goodbye.txt").exists());
    let path = r.recorded.clone().unwrap();
    assert_eq!(path, rec.join("claude/real_explore.jsonl"));
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(!text.is_empty());
    assert!(!text.contains(&secret), "{text}");
    assert!(!text.contains("/Users/someone"), "{text}");
    assert!(!text.contains(&scratch.display().to_string()), "{text}");
    for l in text.lines() {
        serde_json::from_str::<serde_json::Value>(l).unwrap();
    }
}

#[test]
fn nested_cargo_env_removals_list_only_the_test_variables() {
    let dropped = [
        "CARGO_MANIFEST_DIR",
        "CARGO_PKG_NAME",
        "CARGO_PKG_VERSION",
        "CARGO_BIN_EXE_masond",
        "CARGO_CRATE_NAME",
        "CARGO_PRIMARY_PACKAGE",
        "CARGO_TARGET_TMPDIR",
        "RUSTC_BOOTSTRAP",
        "OUT_DIR",
    ];
    let mut names = dropped.to_vec();
    names.extend(["CARGO", "CARGO_HOME", "CARGO_TARGET_DIR", "PATH"]);
    assert_eq!(common::nested_cargo_env_removals(names), dropped.to_vec());
}
